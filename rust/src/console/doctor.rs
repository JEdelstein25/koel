//! `koel:doctor`: app/Console/Commands/DoctorCommand.php, which checks a koel install.
//!
//! The checks run in PHP's order with PHP's lines, except where PHP checks itself: the `zip`
//! extension and `upload_max_filesize`/`post_max_size` lines become the binary's version and
//! build, ffprobe (which the scanner reads formats lofty can't with) is checked after ffmpeg, and
//! full-text search reports Laravel Rust's database engine, which this app uses whatever
//! `SCOUT_DRIVER` says, instead of TNTSearch's index directory or Algolia.
//!
//! Like PHP's, the command exits 0 even when a check fails, and only a check that throws (such as
//! the database or an integration answering with an error) is listed in the closing summary; a
//! directory that isn't writable shows only on its own line. A crontab that `crontab` can't read
//! fails the command, as crontab-manager's exception does.

use std::path::{Path, PathBuf};

use laravel::cache;
use laravel::console::{Console, command, escape_markup};
use laravel::http::client;
use laravel::mail::{self, Message};
use laravel::process::Process;
use laravel::time::ToSpan as _;
use rustix::fs::{Access, access};
use serde_json::Value;

use super::init::media_path_is_set;
use super::output::ArtisanOutput;
use super::scheduler_install;
use crate::config::koel::{Koel, Streaming};
use crate::enums::SongStorageType;
use crate::helpers::{TestableIdentifier as _, Ulid, app_url, artifact_path, koel_version, public_path};
use crate::http::integrations::Connector;
use crate::http::integrations::lastfm::{self, LastfmConnector, LastfmRequest};
use crate::media::image::ImageWriter;
use crate::media::storage;
use crate::models::search::SearchKeys as _;
use crate::models::{Organization, Song, User};
use crate::services::integrations::{lastfm_service, youtube};
use crate::services::license::LicenseService;
use crate::services::spotify;

/// Symfony's `Command::FAILURE`.
const FAILURE: u8 = 1;

/// Check Koel setup
#[command("koel:doctor")]
pub async fn doctor(console: &mut Console) -> laravel::Result<u8> {
    if cfg!(not(unix)) {
        console.components_error("This command is only available on Linux systems.");

        return Ok(FAILURE);
    }

    console.components_alert("Checking Koel setup...");
    console.plain_line("");

    let whoami = Process::new(["whoami"]).run().await?;
    if whoami.output().trim() == "root" {
        console.components_error("This command cannot be run as root.");

        return Ok(FAILURE);
    }

    let mut doctor = Doctor {
        console,
        errors: Vec::new(),
    };

    doctor.check_directory_permissions()?;

    if doctor.check_database_connection().await {
        doctor.check_media_storage().await?;
    } else {
        doctor.warning("Storage type.", "UNKNOWN");
    }

    doctor.check_full_text_search().await;
    doctor.check_api_health().await;
    doctor.check_ffmpeg();
    doctor.check_image_writing().await;
    doctor.check_binary();
    doctor.check_streaming_method();
    doctor.check_service_integrations().await;
    doctor.check_mail_configuration().await;
    doctor.check_scheduler().await?;
    doctor.check_plus_license().await;

    if doctor.errors.is_empty() {
        doctor.console.success_block("Your Koel setup should be good to go!");
    } else {
        doctor.report_erroneous_result();
    }

    Ok(0)
}

struct Doctor<'a> {
    console: &'a mut Console,
    errors: Vec<laravel::Error>,
}

impl Doctor<'_> {
    fn report_erroneous_result(&mut self) {
        self.console
            .components_error("There are errors in your Koel setup. Koel will not work properly.");

        let log = php_base_path().join("storage/logs/laravel.log");
        if is_writable(&log) {
            for error in &self.errors {
                tracing::error!(error = ?error, "[KOEL.DOCTOR] {error}");
            }

            self.console
                .components_error(format!("You can find more details in {}", log.display()));
        } else {
            self.console.components_error("The list of errors is as follows:");

            for (i, error) in self.errors.iter().enumerate() {
                self.console.markup_line(format!(
                    "  <fg=white;bg=red>[{i}]</> {}",
                    escape_markup(error.to_string())
                ));
            }
        }
    }

    async fn check_plus_license(&mut self) {
        match LicenseService::status(false).await {
            Ok(status) if status.has_no_license() => self.info("Koel Plus license status", "Not available"),
            Ok(status) if status.is_valid() => self.success("Koel Plus license status", "Active"),
            Ok(_) => self.error("Koel Plus license status", "Invalid"),
            Err(error) => {
                self.errors.push(error);
                self.warning("Cannot check for Koel Plus license status", "WARNING");
            }
        }
    }

    async fn check_scheduler(&mut self) -> laravel::Result<()> {
        if scheduler_install::installed().await? {
            self.success("Koel scheduler status", "Installed");
        } else {
            self.warning("Koel scheduler status", "Not installed");
        }

        Ok(())
    }

    async fn check_mail_configuration(&mut self) {
        let mailer = laravel::config().mail.default.clone();
        if mailer.is_empty() || mailer == "log" {
            self.warning("Mailer configuration", "Not available");

            return;
        }

        let recipient = format!("{}@mailinator.com", Ulid::generate());
        let sent = mail::to(recipient.as_str())
            .send(Message::new().text("This is a test email."))
            .await;
        self.report("Mailer configuration", sent.map(|_| ()));
    }

    async fn check_service_integrations(&mut self) {
        if lastfm_service::enabled() {
            let result = async {
                let response = LastfmConnector::new()
                    .send(&LastfmRequest::artist_info("Pink Floyd"))
                    .await
                    .map_err(|error| laravel::Error::msg(error.to_string()))?;
                lastfm::artist_information(&response)
                    .map_err(|error| laravel::Error::msg(error.to_string()))?
                    .ok_or_else(|| laravel::Error::msg("No data returned."))
            }
            .await;
            self.report("Last.fm integration", result.map(|_| ()));
        } else {
            self.warning("Last.fm integration", "Not available");
        }

        match youtube_check().await {
            Ok(false) => self.warning("YouTube integration", "Not available"),
            Ok(true) => self.success("YouTube integration", "OK"),
            Err(error) => {
                self.errors.push(error);
                self.error("YouTube integration", "ERROR");
            }
        }

        if spotify::enabled() {
            let result = async {
                cache::forget(spotify::ACCESS_TOKEN_CACHE_KEY).await?;
                spotify::try_get_artist_image("Pink Floyd")
                    .await
                    .map_err(|error| laravel::Error::msg(error.to_string()))?
                    .ok_or_else(|| laravel::Error::msg("No result returned."))
            }
            .await;
            self.report("Spotify integration", result.map(|_| ()));
        } else {
            self.warning("Spotify integration", "Not available");
        }
    }

    fn check_streaming_method(&mut self) {
        let method = laravel::config()
            .section::<Streaming>()
            .method
            .clone()
            .unwrap_or_default();
        self.info("Streaming method", &method);
    }

    /// In place of PHP's extension and `php.ini` lines.
    fn check_binary(&mut self) {
        let profile = if cfg!(debug_assertions) { "debug" } else { "release" };

        self.info("Koel version", koel_version());
        self.info(
            "Binary build",
            &format!("{profile} ({}-{})", std::env::consts::ARCH, std::env::consts::OS),
        );
    }

    fn check_ffmpeg(&mut self) {
        let Some(ffmpeg) = laravel::config().section::<Streaming>().ffmpeg_path.clone() else {
            self.warning("FFmpeg path is not set. Transcoding will not be available.", "WARNING");
            self.warning(
                "FFprobe path is not set. Files in formats only FFprobe reads cannot be scanned.",
                "WARNING",
            );

            return;
        };

        let path = ffmpeg.display();
        self.assert_warning(
            is_executable(&ffmpeg),
            &format!("FFmpeg binary <info>{path}</info> is executable."),
            &format!(
                "FFmpeg binary <info>{path}</info> does not exist or is not executable. Transcoding will not be available."
            ),
        );

        // The scanner looks for it next to ffmpeg.
        let ffprobe = ffmpeg.with_file_name("ffprobe");
        let path = ffprobe.display();
        self.assert_warning(
            ffprobe.is_file() && is_executable(&ffprobe),
            &format!("FFprobe binary <info>{path}</info> is executable."),
            &format!(
                "FFprobe binary <info>{path}</info> does not exist or is not executable. Files in formats only FFprobe reads cannot be scanned."
            ),
        );
    }

    async fn check_api_health(&mut self) {
        let result = client::get(app_url("api/ping")).timeout(30.seconds()).await;
        self.report(
            "API is healthy",
            result
                .map(|_| ())
                .map_err(|error| laravel::Error::msg(error.to_string())),
        );
    }

    async fn check_full_text_search(&mut self) {
        let result = Song::search_keys("foo", 1).await;
        self.report("Full-text search (using the database)", result.map(|_| ()));
    }

    async fn check_database_connection(&mut self) -> bool {
        let result = User::query().count().await;
        let connected = result.is_ok();
        self.report("Checking database connection", result.map(|_| ()));

        connected
    }

    async fn check_media_storage(&mut self) -> laravel::Result<()> {
        let storage = storage::configured()?;
        let kind = storage.storage_type();
        let name = if kind.value().is_empty() { "local" } else { kind.value() };

        if !kind.supported().await? {
            self.error(&format!("Media storage driver <info>{name}</info>"), "Not supported");

            return Ok(());
        }

        if kind == SongStorageType::Local && !media_path_is_set().await? {
            self.warning("Media path", "Not set");

            return Ok(());
        }

        let result = storage.test_setup().await;
        self.report(&format!("Media storage setup (<info>{name}</info>)"), result);

        Ok(())
    }

    /// # Errors
    ///
    /// Fails when the artifacts directory can't be created, as PHP's `artifact_path()` throws.
    fn check_directory_permissions(&mut self) -> laravel::Result<()> {
        let config = laravel::config();
        let base = php_base_path();

        self.assert_directory_permissions(&artifact_path(None, true)?, "Artifacts");
        self.assert_directory_permissions(&base.join("storage/framework/sessions"), "Session");
        self.assert_directory_permissions(&base.join("storage/framework/cache"), "Cache");
        self.assert_directory_permissions(&base.join("storage/logs"), "Log");
        let images = public_path().join(&config.section::<Koel>().image_storage_dir);
        self.assert_directory_permissions(&canonical(&images), "Image storage");

        Ok(())
    }

    async fn check_image_writing(&mut self) {
        match laravel::resolve::<ImageWriter>().await {
            Ok(writer) => self.success("Image processing", writer.format()),
            Err(error) => {
                self.errors.push(error);
                self.error("Image processing", "No supported format");
            }
        }
    }

    fn assert_directory_permissions(&mut self, path: &Path, name: &str) {
        let path_text = path.display();

        if is_readable(path) && is_writable(path) {
            self.success(
                &format!("{name} directory <info>{path_text}</info> is readable/writable."),
                "OK",
            );
        } else {
            self.error(
                &format!("{name} directory <info>{path_text}</info> is not readable/writable."),
                "ERROR",
            );
        }
    }

    fn assert_warning(&mut self, condition: bool, success: &str, warning: &str) {
        if condition {
            self.success(success, "OK");
        } else {
            self.warning(warning, "WARNING");
        }
    }

    /// OK, or ERROR with the error kept for the summary.
    fn report(&mut self, message: &str, result: laravel::Result<()>) {
        match result {
            Ok(()) => self.success(message, "OK"),
            Err(error) => {
                self.errors.push(error);
                self.error(message, "ERROR");
            }
        }
    }

    fn error(&mut self, message: &str, value: &str) {
        self.console
            .components_two_column_detail_styled(message, format!("<error>{value}</error>"));
    }

    fn success(&mut self, message: &str, value: &str) {
        self.console
            .components_two_column_detail_styled(message, format!("<info>{value}</info>"));
    }

    fn warning(&mut self, message: &str, value: &str) {
        self.console
            .components_two_column_detail_styled(message, format!("<comment>{value}</comment>"));
    }

    fn info(&mut self, message: &str, value: &str) {
        self.console.components_two_column_detail_styled(message, value);
    }
}

/// Whether the default organization has a YouTube key (`false`), and YouTube accepts it.
async fn youtube_check() -> laravel::Result<bool> {
    let organization = Organization::default_organization().await?;
    let Some(api_key) = youtube::api_key(&organization).await? else {
        return Ok(false);
    };

    let connector = Connector::youtube(&api_key);
    let request = connector.get("search").query([
        ("part", "snippet"),
        ("type", "video"),
        ("maxResults", "10"),
        ("pageToken", ""),
        ("q", "Pink Floyd Comfortably Numb"),
    ]);
    let body: Value = connector
        .send(request)
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))?
        .json()
        .map_err(|error| laravel::Error::msg(error.to_string()))?;

    if crate::helpers::php::truthy_value(&body["error"]) {
        return Err(laravel::Error::msg(
            body["error"]["message"].as_str().unwrap_or_default().to_owned(),
        ));
    }

    Ok(true)
}

/// PHP's `base_path()`: the repository root, resolved so `EnsureRelativePaths` shortens it.
fn php_base_path() -> PathBuf {
    canonical(&laravel::config().app.base_path.join(".."))
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// `is_readable()`, `is_writable()` and `is_executable()`: access(2) for the real user.
fn is_readable(path: &Path) -> bool {
    access(path, Access::READ_OK).is_ok()
}

fn is_writable(path: &Path) -> bool {
    access(path, Access::WRITE_OK).is_ok()
}

fn is_executable(path: &Path) -> bool {
    path.exists() && access(path, Access::EXEC_OK).is_ok()
}
