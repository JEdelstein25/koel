//! `App\Events\MediaScanCompleted` and its listeners, in the order EventServiceProvider runs
//! them: `DeleteNonExistingRecordsPostScan`, `WriteScanLog` and `InvalidateLibrarySummaries`.
//!
//! The scan's recorded files are deleted as soon as dispatching returns, so the listeners run in
//! the dispatching process, never on a queue.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use laravel::event::{Dispatcher, Event};
use laravel::stream::TryStreamExt;

use super::recorder::ScanSummary;
use crate::config::koel::Koel;
use crate::enums::ScanResultType;
use crate::helpers::storage_path;
use crate::models::ScannedFile;
use crate::repositories::{scanned_files, songs};
use crate::services::{library_manager, library_summary_service};

/// A directory scan finished.
#[derive(Clone, Debug, laravel::event::Event)]
pub struct MediaScanCompleted {
    pub summary: ScanSummary,
}

/// Registers the listeners, for the application's `with_events`.
pub fn listen(events: &mut Dispatcher) {
    events.listen(async |event: Event<MediaScanCompleted>| {
        delete_non_existing_records_post_scan(&event.summary).await?;
        write_scan_log(&event.summary).await;
        library_summary_service::mark_library_changed().await
    });
}

/// `DeleteNonExistingRecordsPostScan`: deletes the local songs the scan didn't find and prunes
/// what they leave empty. A scan that found no file it could read deletes nothing while local
/// songs exist, because an emptied library can't be told from a media directory whose mount went
/// away.
///
/// # Errors
///
/// Fails when the database or the cache fails.
pub async fn delete_non_existing_records_post_scan(summary: &ScanSummary) -> laravel::Result<()> {
    if !summary.has_valid_files() && songs::has_locally_stored_songs().await? {
        tracing::warn!(
            "Scan reported no valid files while the library still holds songs. Refusing to delete them, \
             because a media directory that has become empty, for example a bind mount whose backing \
             filesystem went away, is indistinguishable from a library that was emptied on purpose. If it \
             really was emptied, the rows will be removed by the next scan that finds any file."
        );

        return Ok(());
    }

    let deleted = library_manager::delete_local_songs_missing_from_scan(&summary.scan_id).await?;

    if deleted > 0 {
        tracing::info!("Removed {deleted} song(s) no longer found in the media directory.");
        library_summary_service::mark_library_changed().await?;
    }

    library_manager::prune(false).await?;

    Ok(())
}

/// `WriteScanLog`: writes the scan's errors, or every result when `SYNC_LOG_LEVEL` is `all`, to
/// `storage/logs/sync-YYYYMMDD-HHMMSS.log`, then deletes the oldest scan logs beyond
/// `SCAN_LOG_MAX_FILES`. A scan with nothing to log writes no file. Failures are reported, never
/// returned, as PHP's `rescue` does.
pub async fn write_scan_log(summary: &ScanSummary) {
    if let Err(error) = try_write_scan_log(summary).await {
        laravel::report(error);
    }
}

async fn try_write_scan_log(summary: &ScanSummary) -> laravel::Result<()> {
    let config = laravel::config();
    let config = config.section::<Koel>();
    let kind = (config.sync_log_level != "all").then_some(ScanResultType::Error);
    let directory = storage_path().join("logs");
    let file = directory.join(format!("sync-{}.log", laravel::now().strftime("%Y%m%d-%H%M%S")));

    let mut lines = String::new();
    let mut files = scanned_files::lazy_get_by_scan_id(&summary.scan_id, kind);
    while let Some(scanned) = files.try_next().await? {
        if !lines.is_empty() {
            lines.push('\n');
        }
        write!(lines, "{}", to_scan_result(&scanned))?;
    }

    if lines.is_empty() {
        return Ok(());
    }

    fs::write(&file, lines)?;
    prune_old_logs(&directory, config.scan_log_max_files);

    Ok(())
}

fn to_scan_result(file: &ScannedFile) -> super::ScanResult {
    let path = file.path.clone();

    match file.kind {
        ScanResultType::Success => super::ScanResult::success(path),
        ScanResultType::Skipped => super::ScanResult::skipped(path),
        ScanResultType::Error => super::ScanResult::error(path, file.error.clone()),
    }
}

/// Keeps the newest `max_files` scan logs (by name, which sorts by time); 0 keeps them all.
fn prune_old_logs(directory: &Path, max_files: usize) {
    if max_files == 0 {
        return;
    }

    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let mut logs: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("sync-") && name.ends_with(".log"))
        })
        .collect();
    logs.sort_unstable_by(|a, b| b.cmp(a));

    let mut failed = false;
    for log in logs.iter().skip(max_files) {
        failed |= fs::remove_file(log).is_err();
    }

    if failed {
        tracing::warn!("Could not prune every old scan log under storage/logs; check their ownership.");
    }
}
