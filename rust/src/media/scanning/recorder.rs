//! Port of `App\Services\Scanners\ScannedFileService` and `ScanRecorder`: a scan's results go to
//! `scanned_files`, 500 at a time, so what runs after the scan (deleting songs it didn't find,
//! the scan log) reads them from there.

use laravel::db::{self, col, values};
use laravel::time::ToSpan;

use super::result::ScanResult;
use crate::enums::ScanResultType;
use crate::helpers::simple_hash;
use crate::models::now;
use crate::repositories::scanned_files;

/// How many results a recorder holds before it writes them.
const BATCH_SIZE: usize = 500;

/// `App\Values\Scanning\ScanSummary`: how many files a scan wrote, skipped and couldn't read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScanSummary {
    pub scan_id: String,
    pub success_count: usize,
    pub skipped_count: usize,
    pub error_count: usize,
}

impl ScanSummary {
    /// Whether the scan found any file it could read.
    pub fn has_valid_files(&self) -> bool {
        self.success_count + self.skipped_count > 0
    }
}

/// `ScannedFileService::startScan`: deletes the files of scans that recorded nothing for a day
/// (abandoned, such as by a crash) and starts recording a new scan.
///
/// # Errors
///
/// Fails when the database fails.
pub async fn start_scan() -> laravel::Result<ScanRecorder> {
    let since = laravel::now().datetime().checked_sub(1.day())?;
    let abandoned = scanned_files::get_ids_of_scans_inactive_since(since).await?;

    if !abandoned.is_empty() {
        db::table("scanned_files")
            .filter(col("scan_id").is_in(abandoned))
            .delete()
            .await?;
    }

    Ok(ScanRecorder {
        summary: ScanSummary {
            scan_id: laravel::str::uuid().to_string(),
            ..ScanSummary::default()
        },
        pending: Vec::new(),
    })
}

/// `ScannedFileService::deleteScannedFiles`.
///
/// # Errors
///
/// Fails when the database fails.
pub async fn delete_scanned_files(scan_id: &str) -> laravel::Result<()> {
    db::table("scanned_files")
        .filter(col("scan_id").eq(scan_id))
        .delete()
        .await?;

    Ok(())
}

/// Records one scan's results.
#[derive(Debug)]
pub struct ScanRecorder {
    summary: ScanSummary,
    pending: Vec<ScanResult>,
}

impl ScanRecorder {
    pub fn scan_id(&self) -> &str {
        &self.summary.scan_id
    }

    /// Counts the result, and writes the pending results once there are 500.
    ///
    /// # Errors
    ///
    /// Fails when the database fails.
    pub async fn record(&mut self, result: ScanResult) -> laravel::Result<()> {
        match result.kind {
            ScanResultType::Success => self.summary.success_count += 1,
            ScanResultType::Skipped => self.summary.skipped_count += 1,
            ScanResultType::Error => self.summary.error_count += 1,
        }
        self.pending.push(result);

        if self.pending.len() >= BATCH_SIZE {
            self.flush().await?;
        }

        Ok(())
    }

    /// Writes what's pending and returns the scan's counts.
    ///
    /// # Errors
    ///
    /// Fails when the database fails.
    pub async fn finish(mut self) -> laravel::Result<ScanSummary> {
        self.flush().await?;

        Ok(self.summary)
    }

    async fn flush(&mut self) -> laravel::Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }

        let created = now();
        let rows: Vec<_> = self
            .pending
            .drain(..)
            .map(|result| {
                values! {
                    scan_id: self.summary.scan_id.clone(),
                    path_hash: simple_hash(Some(&result.path)),
                    path: result.path,
                    "type": result.kind,
                    error: result.error,
                    created_at: created,
                }
            })
            .collect();
        db::table("scanned_files").insert(rows).await?;

        Ok(())
    }
}
