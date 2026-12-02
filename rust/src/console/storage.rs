//! The storage setup commands of app/Console/Commands/Storage: `koel:storage`, which picks a
//! driver, and `koel:storage:{local,s3,dropbox,webdav}`, which ask for its settings, write them to
//! `.env` and, for the cloud drivers, upload a test file, putting `.env` back when that fails
//! (`SetupStorageCommand`).
//!
//! PHP clears the config cache after writing `.env`; Laravel Rust has none, and like PHP's, this
//! process keeps the configuration it booted with, so the new settings apply from the next start.
//! Laravel Prompts shows a prompt's hint under it; Laravel Rust's prompts have no hints, so a hint
//! is printed in gray above its prompt, on a terminal only (a run without interaction shows none,
//! as PHP's shows no prompts).

use std::future::Future;

use laravel::cache;
use laravel::config::filesystems::S3Disk;
use laravel::console::{Choice, Console, command, escape_markup};
use laravel::http::client;
use laravel::storage as disks;
use serde_json::Value;

use super::output::ArtisanOutput;
use crate::config::filesystems::{DropboxDisk, WebDavDisk as WebDavConfig};
use crate::config::koel::Koel;
use crate::helpers::{app_url, php};
use crate::media::storage::{
    DROPBOX_ACCESS_TOKEN_CACHE_KEY, DROPBOX_TOKEN_URL, DropboxStorage, S3CompatibleStorage, SongStorage, WebDavDisk,
    WebDavStorage,
};
use crate::models::Setting;
use crate::services::dotenv_editor::DotenvEditor;
use crate::services::{license, setting_service};

/// Symfony's `Command::FAILURE`.
const FAILURE: u8 = 1;

/// Set up and configure Koel’s storage
#[command("koel:storage")]
pub async fn storage(console: &mut Console) -> laravel::Result<u8> {
    console.info_line("This command will set up and configure Koel’s storage.");

    console.info_line("Current storage configuration:");
    let current = laravel::config().section::<Koel>().storage_driver.clone();
    console.components_two_column_detail("Driver", &current);

    if current == "local" {
        let media_path = Setting::get("media_path", None)
            .await?
            .filter(php::truthy_value)
            .and_then(|path| php::string(&path))
            .unwrap_or_else(|| "<not set>".into());
        console.components_two_column_detail("Media path", media_path);
    }

    let driver = if license::is_plus().await? {
        let choices = [
            ("local", "This server"),
            (
                "s3",
                "Amazon S3 or compatible services (DO Spaces, Cloudflare R2, etc.)",
            ),
            ("dropbox", "Dropbox"),
            ("webdav", "WebDAV (NextCloud, ownCloud, etc.)"),
        ];
        let known = choices.iter().any(|(value, _)| *value == current);
        let prompt = console.choice(
            "Where do you want to store your media files?",
            choices.map(|(value, label)| Choice::new(value.to_owned(), label)),
        );

        if known { prompt.default(current) } else { prompt }.await?
    } else {
        "local".to_owned()
    };

    let status = match driver.as_str() {
        "s3" => s3(console).await?,
        "dropbox" => dropbox(console).await?,
        "webdav" => webdav(console).await?,
        _ => local(console).await?,
    };

    if status != 0 {
        return Ok(FAILURE);
    }

    console.success_block("Storage has been set up.");

    Ok(0)
}

/// Set up the local storage for Koel
#[command("koel:storage:local")]
pub async fn local(console: &mut Console) -> laravel::Result<u8> {
    introduce_setup(console, "Setting up local storage for Koel.");

    let media_path = ask_for_media_path(console).await?;
    setting_service::update_media_path(&media_path).await?;

    DotenvEditor::default().set_key("STORAGE_DRIVER", "local")?;

    console.components_info("Local storage has been set up.");

    // Laravel Prompts' `confirm` defaults to yes.
    if console
        .confirm("Would you want to initialize a scan now?")
        .default(true)
        .await?
    {
        // PHP's `$this->call('koel:scan')`, whose exit code it ignores.
        super::scan::scan(None, None, false, false, Vec::new(), Vec::new(), false, None, console).await?;
    }

    Ok(0)
}

/// Asks until the path is readable and writable.
async fn ask_for_media_path(console: &mut Console) -> laravel::Result<String> {
    let current = Setting::get("media_path", None)
        .await?
        .and_then(|path| php::string(&path))
        .unwrap_or_default();

    loop {
        let path = text(
            console,
            "Enter the absolute path to your media files",
            &current,
            "The path must exist and be readable and writable by the web server user.",
        )
        .await?;

        // PHP's `File::isReadable` and `File::isWritable`: access(2) for this user.
        let accessible = rustix::fs::access(
            path.as_str(),
            rustix::fs::Access::READ_OK | rustix::fs::Access::WRITE_OK,
        )
        .is_ok();
        if !path.is_empty() && accessible {
            return Ok(path);
        }

        console.components_error("The path you entered is not read- and/or writeable. Please check and try again.");
    }
}

/// Set up Amazon S3 or a compatible service as the storage driver for Koel
#[command("koel:storage:s3")]
pub async fn s3(console: &mut Console) -> laravel::Result<u8> {
    if !ensure_koel_plus(console, "S3").await? {
        return Ok(FAILURE);
    }

    introduce_setup(
        console,
        "Setting up S3 or an S3-compatible service as the storage driver for Koel.",
    );

    let current = S3CompatibleStorage::disk_config();
    let current_secret = current
        .as_ref()
        .and_then(|disk| disk.credentials.as_ref())
        .map(|credentials| credentials.secret_key.clone())
        .unwrap_or_default();

    let key = text(console, "Enter the access key ID", "", "AWS_ACCESS_KEY_ID").await?;
    let secret = ask_for_secret(
        console,
        "Enter the secret access key",
        &current_secret,
        "AWS_SECRET_ACCESS_KEY.",
    )
    .await?;
    let region = text(
        console,
        "Enter the region",
        "",
        "AWS_REGION. For Cloudflare R2, use \"auto\".",
    )
    .await?;
    let endpoint = text(console, "Enter the endpoint", "", "AWS_ENDPOINT").await?;
    let bucket = text(console, "Enter the bucket name", "", "AWS_BUCKET").await?;

    // The `s3` disk with the new settings and its other ones (path style, URL) unchanged. As
    // Laravel's FilesystemManager does, keys are used only when both are given; otherwise the AWS
    // default credential chain applies.
    let mut disk = current.unwrap_or_else(|| S3Disk::new(String::new(), String::new()));
    disk.bucket.clone_from(&bucket);
    disk.region.clone_from(&region);
    disk.endpoint = Some(endpoint.clone()).filter(|endpoint| !endpoint.is_empty());
    disk.credentials = None;
    if !key.is_empty() && !secret.is_empty() {
        disk = disk.credentials(&key, &secret);
    }

    let config = [
        ("STORAGE_DRIVER", "s3".to_owned()),
        ("AWS_ACCESS_KEY_ID", key),
        ("AWS_SECRET_ACCESS_KEY", secret),
        ("AWS_REGION", region),
        ("AWS_ENDPOINT", endpoint),
        ("AWS_BUCKET", bucket),
    ];

    let verified = save_and_verify_config(
        console,
        &config,
        async move { S3CompatibleStorage::test_setup_on(&disks::build(disk)?).await },
        "Please check your configuration and try again.",
    )
    .await?;

    if !verified {
        return Ok(FAILURE);
    }

    console.components_info("All done!");

    Ok(0)
}

/// Set up Dropbox as the storage driver for Koel
#[command("koel:storage:dropbox")]
pub async fn dropbox(console: &mut Console) -> laravel::Result<u8> {
    let current = laravel::config().section::<DropboxDisk>().clone();
    let mut first_try = true;

    // PHP calls `handle(firstTry: false)` again after each failure.
    loop {
        if !ensure_koel_plus(console, "Dropbox").await? {
            return Ok(FAILURE);
        }

        if first_try {
            introduce_setup(console, "Setting up Dropbox as the storage driver for Koel.");
            first_try = false;
        }

        let app_key = text(console, "Enter your Dropbox app key", &current.app_key, "").await?;
        let app_secret = ask_for_secret(console, "Enter your Dropbox app secret", &current.app_secret, "").await?;
        let access_code = text(
            console,
            "Access code",
            "",
            &format!(
                "Visit {} to authorize Koel, then paste the access code here.",
                app_url(&format!("dropbox/authorize/{}", php::rawurlencode(&app_key)))
            ),
        )
        .await?;

        let response = client::post(DROPBOX_TOKEN_URL)
            .basic_auth(&app_key, &app_secret)
            .form([("code", access_code.as_str()), ("grant_type", "authorization_code")])
            .send()
            .await?;
        let body: Value = response.json().unwrap_or_default();

        if response.failed() {
            console.error_line(format!(
                "Failed to authorize with Dropbox. The server said: {}.",
                php::string(&body["error_description"]).unwrap_or_default()
            ));
            console.info_line("Please try again.");

            continue;
        }

        let refresh_token = php::string(&body["refresh_token"]).unwrap_or_default();
        let storage = DropboxStorage::with_config(DropboxDisk {
            app_key: app_key.clone(),
            app_secret: app_secret.clone(),
            refresh_token: refresh_token.clone(),
        });
        let config = [
            ("STORAGE_DRIVER", "dropbox".to_owned()),
            ("DROPBOX_APP_KEY", app_key),
            ("DROPBOX_APP_SECRET", app_secret),
            ("DROPBOX_REFRESH_TOKEN", refresh_token),
        ];

        let verified = save_and_verify_config(
            console,
            &config,
            async move {
                cache::forget(DROPBOX_ACCESS_TOKEN_CACHE_KEY).await?;
                let result = storage.test_setup().await;
                if result.is_err() {
                    cache::forget(DROPBOX_ACCESS_TOKEN_CACHE_KEY).await?;
                }

                result
            },
            "Please make sure the app has the correct permissions and try again.",
        )
        .await?;

        if verified {
            break;
        }
    }

    console.components_info("All done!");

    Ok(0)
}

/// Set up WebDAV (NextCloud, ownCloud, etc.) as the storage driver for Koel
#[command("koel:storage:webdav")]
pub async fn webdav(console: &mut Console) -> laravel::Result<u8> {
    if !ensure_koel_plus(console, "WebDAV").await? {
        return Ok(FAILURE);
    }

    introduce_setup(console, "Setting up WebDAV as the storage driver for Koel.");

    let current = laravel::config().section::<WebDavConfig>().clone();

    let base_url = text(
        console,
        "Enter your WebDAV base URL",
        current.base_uri.trim_end_matches('/'),
        "For NextCloud, this looks like https://your-nextcloud.example/remote.php/dav/files/<username>/",
    )
    .await?;
    let base_url = php::trim(&base_url);
    let base_url = if base_url.ends_with('/') {
        base_url.to_owned()
    } else {
        format!("{base_url}/")
    };

    let username = text(console, "Enter your WebDAV username", &current.username, "").await?;
    let password = ask_for_secret(console, "Enter your WebDAV password", &current.password, "").await?;
    let path_prefix = text(
        console,
        "Optional path prefix beneath the base URL",
        &current.path_prefix,
        "No leading or trailing slash. Leave empty to use the root.",
    )
    .await?
    .trim_matches('/')
    .to_owned();

    let storage = WebDavStorage::on(WebDavDisk::new(WebDavConfig {
        base_uri: base_url.clone(),
        username: username.clone(),
        password: password.clone(),
        path_prefix: path_prefix.clone(),
    }));
    let config = [
        ("STORAGE_DRIVER", "webdav".to_owned()),
        ("WEBDAV_BASE_URL", base_url),
        ("WEBDAV_USERNAME", username),
        ("WEBDAV_PASSWORD", password),
        ("WEBDAV_PATH_PREFIX", path_prefix),
    ];

    let verified = save_and_verify_config(
        console,
        &config,
        async move { storage.test_setup().await },
        "Please check your configuration and run this command again.",
    )
    .await?;

    if !verified {
        return Ok(FAILURE);
    }

    console.components_info("All done!");

    Ok(0)
}

/// `ensureKoelPlus`.
async fn ensure_koel_plus(console: &mut Console, driver_name: &str) -> laravel::Result<bool> {
    if license::is_plus().await? {
        return Ok(true);
    }

    console.components_error(format!(
        "{driver_name} as a storage driver is only available in Koel Plus."
    ));

    Ok(false)
}

/// `introduceSetup`.
fn introduce_setup(console: &mut Console, description: &str) {
    console.components_info(description);
    console.components_warn("Changing the storage configuration can cause irreversible data loss.");
    console.components_warn("Consider backing up your data before proceeding.");
}

/// Laravel Prompts' `text()`: the answer, or `default` for an empty one or without interaction.
async fn text(console: &mut Console, label: &str, default: &str, hint: &str) -> laravel::Result<String> {
    show_hint(console, hint);

    Ok(console.ask(label).default(default).await?)
}

/// `askForSecret`: a masked answer, or the current value for an empty one.
async fn ask_for_secret(console: &mut Console, label: &str, current: &str, hint: &str) -> laravel::Result<String> {
    let hint = if current.is_empty() {
        hint.to_owned()
    } else {
        php::trim(&format!("{hint} Leave blank to keep the current one.")).to_owned()
    };
    show_hint(console, &hint);

    let entered = console.password(label).default("").await?;

    Ok(if entered.is_empty() {
        current.to_owned()
    } else {
        entered
    })
}

fn show_hint(console: &mut Console, hint: &str) {
    if !hint.is_empty() && console.is_interactive() {
        console.markup_line(format!("  <fg=gray>{}</>", escape_markup(hint)));
    }
}

/// `saveAndVerifyConfig`: writes `config` to `.env`, then runs `upload_test_file`; when that
/// fails, says why and puts `.env` back.
async fn save_and_verify_config(
    console: &mut Console,
    config: &[(&str, String)],
    upload_test_file: impl Future<Output = laravel::Result<()>>,
    failure_hint: &str,
) -> laravel::Result<bool> {
    let mut editor = DotenvEditor::default();
    editor.backup()?.set_keys(config)?;

    console.comment_line("Uploading a test file to make sure everything is working...");

    if let Err(error) = upload_test_file.await {
        console.error_line(format!("Failed to upload a test file: {error}."));
        console.comment_line(failure_hint);
        editor.restore()?;

        return Ok(false);
    }

    Ok(true)
}
