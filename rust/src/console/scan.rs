//! `koel:scan`, sequential for now: app/Console/Commands/ScanCommand.php scanning the media path
//! with `--force` and `--jobs`. #112 adds the watch record, `--owner`, `--private`, `--ignore`,
//! `--only`, parallel workers, scan records and the cleanup after a scan.

use std::path::Path;

use laravel::console::{Console, command};

use crate::config::koel::Koel;
use crate::media::scanning::configuration::ScanConfiguration;
use crate::media::scanning::directory_scanner;
use crate::models::Setting;
use crate::repositories::users;
use crate::services::license;

/// Scan for songs in the configured directory.
#[command("koel:scan", visible_alias = "koel:sync")]
pub async fn scan(
    /// Force re-scanning even unchanged files.
    #[arg(short = 'F', long)]
    force: bool,
    /// Number of parallel worker processes (files are scanned one after another for now).
    #[arg(short = 'J', long)]
    jobs: Option<usize>,
    console: &mut Console,
) -> laravel::Result<u8> {
    if laravel::config().section::<Koel>().storage_driver != "local" {
        console.error("This command only works with the local storage driver.");

        return Ok(2);
    }

    let Some(media_path) = Setting::get("media_path", None)
        .await?
        .and_then(|value| value.as_str().map(str::to_owned))
        .filter(|path| !path.is_empty())
    else {
        console.error("Media path hasn't been configured. Run this command interactively to set it up.");

        return Ok(2);
    };

    let owner = users::get_or_create_first_admin().await?;
    console.warn(format!(
        "No song owner specified. Setting the first admin ({}, ID {}) as owner.",
        owner.name, owner.id
    ));

    // When scanning from the command line, songs are public by default.
    let config = ScanConfiguration {
        make_public: true,
        force,
        // Plus keeps artists per user.
        edition: license::edition().await?,
        ..ScanConfiguration::new(owner.id)
    };

    let _ = jobs;
    console.info(format!("Scanning {media_path}"));

    let summary = directory_scanner::scan(Path::new(&media_path), &config, |result| {
        if result.is_error() {
            tracing::debug!("{result}");
        }
    })
    .await?;

    console.new_line();
    console.info("Scanning completed!");
    console.line(format!("  ⇂ {} new or updated song(s)", summary.success_count));
    console.line(format!("  ⇂ {} unchanged song(s)", summary.skipped_count));
    console.line(format!("  ⇂ {} invalid file(s)", summary.error_count));

    Ok(0)
}
