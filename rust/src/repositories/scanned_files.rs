//! `ScannedFileRepository`.

use laravel::db::{self, col};
use laravel::stream::{BoxStream, StreamExt, TryStreamExt};
use laravel::time::civil::DateTime;

use crate::enums::ScanResultType;
use crate::models::ScannedFile;

/// The files a scan recorded, of one result type when `kind` is given, a page at a time.
pub fn lazy_get_by_scan_id(
    scan_id: &str,
    kind: Option<ScanResultType>,
) -> BoxStream<'static, laravel::Result<ScannedFile>> {
    db::table("scanned_files")
        .filter(col("scan_id").eq(scan_id))
        .filter(kind.map(|kind| col("type").eq(kind)))
        .lazy_by_id(1000, "id")
}

/// The paths of the files a scan didn't skip, a page at a time.
pub fn lazy_get_unskipped_paths_by_scan_id(scan_id: &str) -> BoxStream<'static, laravel::Result<String>> {
    db::table("scanned_files")
        .select(["id", "path"])
        .filter(col("scan_id").eq(scan_id))
        .filter(col("type").ne(ScanResultType::Skipped))
        .lazy_by_id::<(i64, String)>(1000, "id")
        .map_ok(|(_, path)| path)
        .boxed()
}

/// The scans whose last file was recorded before `since`.
pub async fn get_ids_of_scans_inactive_since(since: DateTime) -> laravel::Result<Vec<String>> {
    db::table("scanned_files")
        .group_by(["scan_id"])
        .having(col("created_at").max().lt(since))
        .pluck("scan_id")
        .await
}
