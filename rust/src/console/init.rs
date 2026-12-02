//! `koel:init`: app/Console/Commands/InitCommand.php, the install and upgrade wizard.
//!
//! PHP changes its configuration in memory after writing a new `APP_KEY` or database settings to
//! `.env`. Laravel Rust's configuration is fixed when the process boots, so after either write the
//! wizard continues in a new process of this binary, which boots with the new `.env`
//! ([`RESUMED`] tells it to skip the steps already done). Without a generated key, as on an
//! upgrade, everything runs in this process.
//!
//! Like PHP's, it doesn't put `.env` back when a later step fails: rows written before the
//! failure, such as the admin's Subsonic API key, are encrypted with the key it wrote.

use std::path::{Path, PathBuf};
use std::time::Instant;

use laravel::console::{Choice, Console, command};
use laravel::container::Inject;
use laravel::crypt::Encrypter;
use laravel::db::{DatabaseManager, Migrations};
use laravel::process::Process;
use laravel_database::db::migrations::Migrator;

use super::output::{ArtisanOutput, TaskResult};
use super::scheduler_install::{self, queue_worker_note};
use crate::config::koel::Koel;
use crate::events::NewVersionDeployed;
use crate::helpers::php;
use crate::media::image::legacy_artwork;
use crate::models::{Setting, User};
use crate::repositories::users;
use crate::services::dotenv_editor::DotenvEditor;
use crate::services::{build_identifier, public_storage_linker, pwa_manifest_service, setting_service};

/// Symfony's `Command::FAILURE`.
const FAILURE: u8 = 1;

const NON_INTERACTION_MAX_DATABASE_ATTEMPT_COUNT: u32 = 10;

/// Set on the process the wizard continues in.
const RESUMED: &str = "KOEL_INIT_RESUMED";

const DOCS_URL: &str = "https://docs.koel.dev";
const SPONSOR_GITHUB_URL: &str = "https://github.com/users/phanan/sponsorship";

/// Install or upgrade Koel
#[command("koel:init")]
pub async fn init(
    /// Do not compile front-end assets
    #[arg(long)]
    no_assets: bool,
    /// Do not install scheduler
    #[arg(long)]
    no_scheduler: bool,
    manager: Inject<DatabaseManager>,
    migrations: Inject<Migrations>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let resumed = std::env::var_os(RESUMED).is_some();
    let mut wizard = Wizard {
        console,
        manager: &manager,
        migrations: &migrations,
        no_assets,
        no_scheduler,
        admin_seeded: false,
    };

    if !resumed {
        wizard.console.components_alert("KOEL INSTALLATION WIZARD");
        wizard.console.components_info(format!(
            "Remember, you can always install/upgrade manually using the guide at {DOCS_URL}"
        ));

        if wizard.no_interaction() {
            wizard.console.components_info("Running in no-interaction mode");
        }
    }

    match wizard.run(resumed).await {
        Ok(Some(status)) => return Ok(status),
        Ok(None) => {}
        Err(error) => {
            // PHP's `Log::error($e)`.
            tracing::error!(error = %error, "koel:init failed");

            let console = wizard.console;
            console.components_error("Oops! Koel installation or upgrade didn't finish successfully.");
            console.components_error("Please check the error log at storage/logs/laravel.log and try again.");
            console.components_error("For further troubleshooting, visit https://docs.koel.dev/troubleshooting.");
            console.components_error("😥 Sorry for this. You deserve better.");

            return Ok(FAILURE);
        }
    }

    let admin_seeded = wizard.admin_seeded;
    let console = wizard.console;
    console.blank_line();
    console.components_success("All done!");

    if laravel::config().app.env.is_local() {
        console.components_info(format!(
            "🏗️ Koel can now be run from localhost with `{} serve`",
            binary_command()
        ));
    } else {
        console.components_info(format!(
            "🌟 A shiny Koel is now available at {}",
            laravel::config().app.url
        ));
    }

    if admin_seeded {
        console.components_info(format!(
            "🧑‍💻 Log in with email {} and password {}",
            User::FIRST_ADMIN_EMAIL,
            User::FIRST_ADMIN_PASSWORD
        ));
    }

    if !media_path_is_set().await? {
        console.components_info(format!(
            "📀 You can set up the storage with `{} koel:storage`",
            binary_command()
        ));
    }

    queue_worker_note(console);
    console.components_info(format!("🛟 Documentation can be found at {DOCS_URL}"));
    console.components_info(format!(
        "🤗 Consider supporting Koel’s development: {SPONSOR_GITHUB_URL}"
    ));
    console.components_info("🤘 Finally, thanks for using Koel. You rock!");

    Ok(0)
}

struct Wizard<'a> {
    console: &'a mut Console,
    manager: &'a DatabaseManager,
    migrations: &'a Migrations,
    no_assets: bool,
    no_scheduler: bool,
    admin_seeded: bool,
}

impl Wizard<'_> {
    /// The steps of `handle`, in PHP's order. Returns the exit status of the process the wizard
    /// continued in, if it did.
    async fn run(&mut self, resumed: bool) -> laravel::Result<Option<u8>> {
        if !resumed {
            self.clear_caches().await;
            self.ensure_env_file_exists().await?;

            if self.maybe_generate_app_key().await? {
                return self.resume().map(Some);
            }
        }

        if self.maybe_set_up_database().await? {
            return self.resume().map(Some);
        }

        self.migrate_database().await?;
        self.maybe_seed_database().await?;
        self.link_storage();
        self.migrate_legacy_images().await?;
        self.maybe_set_media_path().await?;
        self.maybe_compile_front_end_assets().await?;
        self.remove_legacy_manifests();
        self.try_installing_scheduler().await;
        self.announce_update().await;

        Ok(None)
    }

    /// PHP's `--no-interaction`.
    fn no_interaction(&self) -> bool {
        self.console.no_interaction
    }

    /// Times `work` and writes its task line, `FAIL` when it fails.
    async fn task<T>(
        &mut self,
        description: &str,
        work: impl Future<Output = laravel::Result<T>>,
    ) -> laravel::Result<T> {
        let started = Instant::now();
        let result = work.await;
        let outcome = if result.is_ok() {
            TaskResult::Success
        } else {
            TaskResult::Failure
        };
        self.console
            .components_task(description, Some(started.elapsed()), outcome);

        result
    }

    /// `config:clear` has nothing to clear here. The cache store may live in a table a fresh
    /// database doesn't have before it's migrated, so a store that can't be flushed is no failure.
    async fn clear_caches(&mut self) {
        let started = Instant::now();
        if let Err(error) = laravel::cache::flush().await {
            tracing::debug!(error = %error, "koel:init couldn't clear the cache");
        }
        self.console
            .components_task("Clearing caches", Some(started.elapsed()), TaskResult::Success);
    }

    async fn ensure_env_file_exists(&mut self) -> laravel::Result<()> {
        let base_path = &laravel::config().app.base_path;
        let env_file = base_path.join(".env");

        if env_file.is_dir() {
            let message = format!(
                "{} is a directory. If you mount it with Docker, create the file on the host first.",
                env_file.display()
            );
            self.console.components_error(&message);

            return Err(laravel::Error::msg(message));
        }

        if env_file.exists() {
            self.console
                .components_task(".env file exists -- skipping", None, TaskResult::Success);
        } else {
            let example = base_path.join(".env.example");
            self.task("Copying .env file", async { Ok(std::fs::copy(&example, &env_file)?) })
                .await?;
        }

        Ok(())
    }

    /// Returns whether it wrote a new key.
    async fn maybe_generate_app_key(&mut self) -> laravel::Result<bool> {
        let config = laravel::config();
        let current = config.app.key.clone().filter(|key| !key.is_empty());
        let description = if current.is_some() {
            "Retrieving app key"
        } else {
            "Generating app key"
        };

        let key = self
            .task(description, async {
                match &current {
                    Some(key) => Ok(key.clone()),
                    // Generated here rather than with `key:generate`, as PHP does.
                    None => {
                        let key = Encrypter::generate_key(config.app.cipher);
                        DotenvEditor::default().set_key("APP_KEY", &key)?;
                        Ok(key)
                    }
                }
            })
            .await?;

        self.console.components_task(
            format!("Using app key: {}", str_limit(&key, 16)),
            None,
            TaskResult::Success,
        );

        Ok(current.is_none())
    }

    /// Returns whether it wrote new database settings, which only a new process connects with.
    async fn maybe_set_up_database(&mut self) -> laravel::Result<bool> {
        let mut attempt = 0;

        loop {
            // In non-interactive mode, retry a little in case of a temporary failure, and no more.
            if attempt >= NON_INTERACTION_MAX_DATABASE_ATTEMPT_COUNT && self.no_interaction() {
                self.console
                    .components_error("Maximum database connection attempts reached. Giving up.");

                return Ok(false);
            }

            attempt += 1;

            let connected = async { self.manager.default_connection()?.query("SELECT 1").select().await }.await;

            let Err(error) = connected else {
                return Ok(false);
            };
            tracing::error!(error = %error, "koel:init can't connect to the database");

            // Only interactive runs change the credentials; otherwise an admin must fix them, and a
            // passing connection failure doesn't wipe them.
            if self.no_interaction() {
                self.console.components_warn(format!(
                    "Cannot connect to the database. Attempt: {attempt}/{NON_INTERACTION_MAX_DATABASE_ATTEMPT_COUNT}"
                ));
            } else {
                self.console
                    .components_warn("Cannot connect to the database. Let's set it up.");
                self.set_up_database().await?;

                return Ok(true);
            }
        }
    }

    /// Asks for the database credentials and writes them to `.env`. SQL Server, which PHP also
    /// offers, has no Laravel Rust driver.
    async fn set_up_database(&mut self) -> laravel::Result<()> {
        let console = &mut *self.console;
        let connection = console
            .choice(
                "Your DB driver of choice",
                [
                    Choice::new("mysql".to_owned(), "MySQL/MariaDB"),
                    Choice::new("pgsql".to_owned(), "PostgreSQL"),
                    Choice::new("sqlite-e2e".to_owned(), "SQLite"),
                ],
            )
            .default("mysql".to_owned())
            .await?;

        let (mut host, mut port, mut username, mut password) =
            (String::new(), String::new(), String::new(), String::new());
        let database = if connection == "sqlite-e2e" {
            console.ask("Absolute path to the DB file").await?
        } else {
            host = console.ask("DB host").autocomplete(["127.0.0.1", "localhost"]).await?;
            port = console.ask("DB port (leave empty for default)").await?;
            let database = console.ask("DB name").autocomplete(["koel"]).await?;
            username = console.ask("DB user").autocomplete(["koel"]).await?;
            password = console.password("DB password").await?;
            database
        };

        DotenvEditor::default().set_keys(&[
            ("DB_HOST", host.as_str()),
            ("DB_PORT", port.as_str()),
            ("DB_USERNAME", username.as_str()),
            ("DB_PASSWORD", password.as_str()),
            ("DB_CONNECTION", connection.as_str()),
            ("DB_DATABASE", database.as_str()),
        ])?;

        Ok(())
    }

    /// The Rust migrations, starting with the baseline that builds koel's schema on an empty
    /// database and adopts one PHP migrated (#81).
    async fn migrate_database(&mut self) -> laravel::Result<()> {
        let migrator = Migrator {
            connection: self.manager.default_connection()?,
            migrations: self.migrations,
        };

        self.task("Migrating database", async {
            migrator.migrate(|_| {}).await.map(|_| ())
        })
        .await
    }

    async fn maybe_seed_database(&mut self) -> laravel::Result<()> {
        if User::query().count().await? == 0 {
            self.task("Creating default admin account", users::get_or_create_first_admin())
                .await?;
            self.admin_seeded = true;

            self.task("Seeding data", crate::seeders::database()).await?;
        } else {
            self.console
                .components_task("Data already seeded -- skipping", None, TaskResult::Success);
        }

        Ok(())
    }

    fn link_storage(&mut self) {
        let started = Instant::now();
        let linked = public_storage_linker::link();
        self.console
            .components_task("Linking storage", Some(started.elapsed()), TaskResult::Success);

        if !linked {
            self.console.components_warn(
                "Failed to link storage. Album and artist images may not load until you link public/storage to storage/app/public manually.",
            );
        }
    }

    async fn migrate_legacy_images(&mut self) -> laravel::Result<()> {
        if !legacy_artwork::has_legacy_directory() {
            return Ok(());
        }

        let count = legacy_artwork::pending_count();

        if count == 0 {
            legacy_artwork::migrate().await?;

            return Ok(());
        }

        let migrated = self
            .task(&format!("Migrating {count} legacy image(s)"), legacy_artwork::migrate())
            .await?;

        if !migrated {
            self.console.components_warn(
                "Some legacy images could not be migrated. Keeping public/img/storage for manual recovery.",
            );
        }

        Ok(())
    }

    async fn maybe_set_media_path(&mut self) -> laravel::Result<()> {
        if media_path_is_set().await? {
            return Ok(());
        }

        let configured = laravel::config()
            .section::<Koel>()
            .media_path
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned())
            .filter(|path| !path.is_empty());

        if self.no_interaction() {
            let Some(path) = configured else {
                return Ok(());
            };

            if is_valid_media_path(Path::new(&path)) {
                setting_service::update_media_path(&path).await?;
            } else {
                self.console
                    .components_warn(format!("The path {path} does not exist or not readable. Skipping."));
            }

            return Ok(());
        }

        self.console.blank_line();
        self.console.info_line(
            "The absolute path to your media directory. You can leave it blank and set it later via the web interface.",
        );
        self.console
            .info_line("If you plan to use Koel with a cloud provider (S3 or Dropbox), you can also skip this.");

        loop {
            let prompt = self.console.ask("Media path");
            let path = match &configured {
                Some(configured) => prompt.default(configured.clone()).await?,
                None => prompt.await?,
            };

            if path.is_empty() {
                return Ok(());
            }

            if is_valid_media_path(Path::new(&path)) {
                setting_service::update_media_path(&path).await?;

                return Ok(());
            }

            self.console
                .components_error("The path does not exist or not readable. Try again?");
        }
    }

    async fn maybe_compile_front_end_assets(&mut self) -> laravel::Result<()> {
        if self.no_assets {
            return Ok(());
        }

        let verbose = self.console.is_verbose();
        let output = self
            .task("Installing npm dependencies", run_ok_or_throw("pnpm install --color"))
            .await?;
        self.print_process_output(verbose, &output);

        let output = self
            .task("Compiling frontend assets", run_ok_or_throw("pnpm run --color build"))
            .await?;
        self.print_process_output(verbose, &output);

        Ok(())
    }

    /// PHP prints the output of the asset commands with `-v` as it arrives; here it follows the
    /// command's task line.
    fn print_process_output(&mut self, verbose: bool, output: &str) {
        if verbose {
            for line in output.lines() {
                self.console.raw_line(line);
            }
        }
    }

    fn remove_legacy_manifests(&mut self) {
        let started = Instant::now();
        pwa_manifest_service::remove_uncustomized_legacy_files();
        self.console.components_task(
            "Removing legacy manifests",
            Some(started.elapsed()),
            TaskResult::Success,
        );
    }

    /// PHP calls `koel:scheduler:install` and warns when it fails. Its failures to read or write
    /// the crontab end PHP's whole install; here they get the warning instead.
    async fn try_installing_scheduler(&mut self) {
        if cfg!(windows) || self.no_scheduler {
            return;
        }

        let started = Instant::now();
        let installed = scheduler_install::install().await;
        let outcome = if installed.is_ok() {
            TaskResult::Success
        } else {
            TaskResult::Failure
        };
        self.console
            .components_task("Installing Koel scheduler", Some(started.elapsed()), outcome);

        if let Err(error) = installed {
            laravel::report(error);
            self.console.components_warn(
                "Failed to install scheduler. Please install manually: https://docs.koel.dev/cli-commands#command-scheduling",
            );
        }
    }

    /// `koel:announce-update`, quietly; any error marks the task failed, as PHP's `rescue` does.
    async fn announce_update(&mut self) {
        let started = Instant::now();
        let announced = async {
            if let Some(build) = build_identifier::koel_build_id().await {
                NewVersionDeployed { build }.dispatch().await?;
            }

            Ok::<_, laravel::Error>(())
        }
        .await;

        let outcome = match announced {
            Ok(()) => TaskResult::Success,
            Err(error) => {
                laravel::report(error);
                TaskResult::Failure
            }
        };
        self.console
            .components_task("Announcing the update to open tabs", Some(started.elapsed()), outcome);
    }

    /// Runs this command again in a new process of this binary, which reads the `.env` this one
    /// wrote, and returns its exit status.
    fn resume(&self) -> laravel::Result<u8> {
        let status = std::process::Command::new(std::env::current_exe()?)
            .args(std::env::args_os().skip(1))
            .env(RESUMED, "1")
            .status()?;

        Ok(status
            .code()
            .map_or(FAILURE, |code| u8::try_from(code).unwrap_or(FAILURE)))
    }
}

async fn media_path_is_set() -> laravel::Result<bool> {
    Ok(Setting::get("media_path", None)
        .await?
        .is_some_and(|path| php::truthy_value(&path)))
}

/// `File::isDirectory($path) && File::isReadable($path)`.
fn is_valid_media_path(path: &Path) -> bool {
    path.is_dir() && rustix::fs::access(path, rustix::fs::Access::READ_OK).is_ok()
}

/// `Process::forever()->run($command)`, failing unless it succeeds, with its output.
async fn run_ok_or_throw(command: &str) -> laravel::Result<String> {
    let result = Process::shell(command).path(repository_root()).forever().run().await?;

    if !result.successful() {
        return Err(laravel::Error::msg(format!("`{command}` failed")));
    }

    Ok(format!("{}{}", result.output(), result.error_output()))
}

/// PHP's `base_path()`, where `package.json` is: the directory above the Rust app's base path.
fn repository_root() -> PathBuf {
    laravel::config().app.base_path.join("..")
}

/// How to run this binary from the current directory, for the hints PHP gives as `php artisan`.
fn binary_command() -> String {
    let Ok(binary) = std::env::current_exe() else {
        return "koel".to_owned();
    };

    match (binary.parent(), std::env::current_dir()) {
        (Some(directory), Ok(current)) if directory == current => {
            format!("./{}", binary.file_name().unwrap_or_default().to_string_lossy())
        }
        _ => binary.display().to_string(),
    }
}

/// `Str::limit($value, $limit)`: the first `limit` characters and `...` when there are more.
fn str_limit(value: &str, limit: usize) -> String {
    if value.chars().count() <= limit {
        value.to_owned()
    } else {
        format!("{}...", value.chars().take(limit).collect::<String>())
    }
}
