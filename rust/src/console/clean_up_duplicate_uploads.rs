//! `koel:clean-up-duplicate-uploads`: app/Console/Commands/CleanUpDuplicateUploadsCommand.php,
//! which the schedule runs daily through a `RunCommand` job.

use laravel::console::{Console, command};
use serde_json::Value;

use super::output::ArtisanOutput;
use crate::media::upload;
use crate::models::user_preferences::php_int;
use crate::repositories::duplicate_uploads;

/// Remove stale duplicate upload entries and their associated files.
#[command("koel:clean-up-duplicate-uploads")]
pub async fn clean_up_duplicate_uploads(
    /// Remove entries older than this many days.
    #[arg(long)]
    days: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    // `(int) $this->option('days')`: numeric text up to its first non-numeric character, otherwise 0.
    let days = days.map(|days| php_int(&Value::String(days))).unwrap_or(7);

    if days < 1 {
        console.components_error("The --days option must be a positive integer.");

        return Ok(1);
    }

    let stale_uploads = duplicate_uploads::get_stale_uploads(days).await?;
    let count = stale_uploads.len();

    if count == 0 {
        console.components_info("No stale duplicate uploads found.");

        return Ok(0);
    }

    upload::discard(stale_uploads).await?;
    console.components_info(format!("{count} stale duplicate upload(s) removed."));

    Ok(0)
}
