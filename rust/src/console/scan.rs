//! `koel:scan`: app/Console/Commands/ScanCommand.php, scanning the media path or applying one
//! watch record (`koel:scan "<record>"`).

use std::path::Path;

use laravel::console::{Console, Progress, PromptError, command, escape_markup};

use super::output::ArtisanOutput;
use crate::config::koel::{Koel, Scan};
use crate::media::scanning::configuration::ScanConfiguration;
use crate::media::scanning::directory_scanner::{self, ScanProgress};
use crate::media::scanning::watch_record::{self, InotifyWatchRecord};
use crate::models::{Setting, User};
use crate::repositories::users;
use crate::services::license;

/// Symfony's `Command::INVALID`.
const INVALID: u8 = 2;

/// Scan for songs in the configured directory.
#[command("koel:scan", visible_alias = "koel:sync")]
pub async fn scan(
    /// A single watch record, such as "DELETE /media/gone.mp3" (inotifywait's
    /// `--format "%e %w%f"`).
    record: Option<String>,
    /// The ID of the user who should own the newly scanned songs. Defaults to the first admin user.
    #[arg(short = 'O', long)]
    owner: Option<String>,
    /// Whether to make the newly scanned songs private to the user.
    #[arg(short = 'P', long)]
    private: bool,
    /// Show each file's result, as --verbose does.
    #[arg(short = 'V')]
    verbose_files: bool,
    /// The comma-separated tags to ignore (exclude) from scanning.
    #[arg(short = 'I', long)]
    ignore: Vec<String>,
    /// The comma-separated tags to scan, ignoring all others.
    #[arg(long)]
    only: Vec<String>,
    /// Force re-scanning even unchanged files.
    #[arg(short = 'F', long)]
    force: bool,
    /// Number of files to read in parallel (default SCAN_JOBS, 4).
    #[arg(short = 'J', long)]
    jobs: Option<usize>,
    console: &mut Console,
) -> laravel::Result<u8> {
    if laravel::config().section::<Koel>().storage_driver != "local" {
        console.components_error("This command only works with the local storage driver.");

        return Ok(INVALID);
    }

    let ignores = match ScanConfiguration::resolve_ignored_tags(&ignore, &only) {
        Ok(ignores) => ignores,
        Err(error) => {
            console.components_error(error.to_string());

            return Ok(INVALID);
        }
    };

    let Some(media_path) = media_path(console).await? else {
        return Ok(INVALID);
    };

    let Some(owner) = owner_of_new_songs(owner.as_deref(), console).await? else {
        return Ok(INVALID);
    };

    // When scanning from the command line, songs are public unless asked otherwise.
    let config = ScanConfiguration {
        make_public: !private,
        ignores,
        force,
        // Plus keeps artists per user.
        edition: license::edition().await?,
        ..ScanConfiguration::new(owner.id)
    };

    if let Some(record) = record.filter(|record| !record.is_empty()) {
        watch_record::scan(&InotifyWatchRecord::parse(&record)?, &config).await?;

        return Ok(0);
    }

    let jobs = jobs
        .filter(|jobs| *jobs > 0)
        .unwrap_or(laravel::config().section::<Scan>().jobs as usize)
        .max(1);

    console.components_info(if jobs > 1 {
        format!("Scanning {media_path} with {jobs} parallel workers.")
    } else {
        format!("Scanning {media_path}")
    });

    if !config.ignores.is_empty() {
        console.components_info(format!("Ignoring tag(s): {}", config.ignores.join(", ")));
    }

    let verbose = verbose_files || console.is_verbose();
    let summary = {
        let mut reporter = Reporter {
            console: Some(&mut *console),
            progress: None,
            verbose,
            media_path: &media_path,
        };
        let summary =
            directory_scanner::scan(Path::new(&media_path), &config, jobs, |event| reporter.report(event)).await;
        if let Some(progress) = reporter.progress.take() {
            progress.finish("")?;
        }

        summary?
    };

    // PHP's `newLine(2)`, after its progress bar, which ours draws on stderr.
    console.blank_line();
    console.blank_line();
    console.components_info("Scanning completed!");
    console.components_bullet_list([
        format!("<fg=green>{}</> new or updated song(s)", summary.success_count),
        format!("<fg=yellow>{}</> unchanged song(s)", summary.skipped_count),
        format!("<fg=red>{}</> invalid file(s)", summary.error_count),
    ]);

    Ok(0)
}

/// The `media_path` setting, or the directory the user gives when it's unset, which is then
/// stored. `None` when it's unset and there's no one to ask.
async fn media_path(console: &mut Console) -> laravel::Result<Option<String>> {
    let configured = Setting::get("media_path", None)
        .await?
        .and_then(|value| value.as_str().map(str::to_owned))
        .filter(|path| !path.is_empty());

    if configured.is_some() {
        return Ok(configured);
    }

    console.warn_line("Media path hasn't been configured. Let's set it up.");

    loop {
        let path = match console.ask("Absolute path to your media directory").await {
            Ok(path) => path,
            Err(PromptError::NonInteractive(_)) => {
                console.components_error(
                    "Media path hasn't been configured. Run this command interactively to set it up.",
                );

                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        };

        if Path::new(&path).is_dir() && std::fs::read_dir(&path).is_ok() {
            let path = canonicalize_media_path(&path);
            Setting::set("media_path", &path, None).await?;

            return Ok(Some(path));
        }

        console.error_line("The path does not exist or is not readable. Try again.");
    }
}

/// `SettingService::canonicalizeMediaPath`: single separators, no trailing one, and the real
/// path when there is one.
fn canonicalize_media_path(path: &str) -> String {
    let mut collapsed = String::with_capacity(path.len());
    for character in path
        .chars()
        .map(|character| if character == '\\' { '/' } else { character })
    {
        if !(character == '/' && collapsed.ends_with('/')) {
            collapsed.push(character);
        }
    }

    if collapsed == "/" {
        return collapsed;
    }

    let trimmed = collapsed.trim_end_matches('/');
    std::fs::canonicalize(trimmed).map_or_else(|_| trimmed.to_owned(), |real| real.to_string_lossy().into_owned())
}

/// The `--owner` user, or the first admin (created when there's none). `None` when `--owner`
/// names no user.
async fn owner_of_new_songs(owner: Option<&str>, console: &mut Console) -> laravel::Result<Option<User>> {
    let Some(owner) = owner else {
        let admin = users::get_or_create_first_admin().await?;
        console.components_warn(format!(
            "No song owner specified. Setting the first admin ({}, ID {}) as owner.",
            admin.name, admin.id
        ));

        return Ok(Some(admin));
    };

    let user = match owner.trim().parse::<i64>() {
        Ok(id) => User::find(id).await?,
        Err(_) => None,
    };

    match &user {
        Some(user) => console.components_info(format!("Setting owner to {} (ID {}).", user.name, user.id)),
        None => console.components_error(format!("User with ID {owner} does not exist.")),
    }

    Ok(user)
}

/// Shows a scan's progress: a progress bar, or each file's result when verbose.
struct Reporter<'a> {
    /// The console until the progress bar takes it.
    console: Option<&'a mut Console>,
    progress: Option<Progress<'a>>,
    verbose: bool,
    media_path: &'a str,
}

impl Reporter<'_> {
    fn report(&mut self, event: ScanProgress<'_>) {
        match event {
            ScanProgress::PathsGathered(count) => {
                if !self.verbose
                    && let Some(console) = self.console.take()
                {
                    self.progress = console.progress(count as u64, "").ok();
                }
            }
            ScanProgress::Scanned(result) => {
                if let Some(progress) = &mut self.progress {
                    progress.advance(1);
                }

                let Some(console) = self.console.as_deref_mut().filter(|_| self.verbose) else {
                    return;
                };
                let path = result
                    .path
                    .replacen(self.media_path, "", 1)
                    .trim_matches('/')
                    .to_owned();
                let status = if result.is_success() {
                    "<fg=green>OK</>"
                } else if result.is_skipped() {
                    "<fg=yellow>SKIPPED</>"
                } else {
                    "<fg=red>ERROR</>"
                };
                console.markup_line(format!("  {} {status}", escape_markup(&path)));

                if let Some(error) = result.error.as_deref().filter(|_| result.is_error()) {
                    console.markup_line(format!("<fg=red>{}</>", escape_markup(error)));
                }
            }
        }
    }
}
