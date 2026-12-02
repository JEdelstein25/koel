//! Port of `App\Values\WatchRecord\InotifyWatchRecord` and `App\Services\Scanners\WatchRecordScanner`:
//! `koel:scan "<record>"` applies one line of
//! `inotifywait -rme move,close_write,delete --format "%e %w%f" $MEDIA_PATH` to the library, such
//! as `DELETE /media/gone.mp3`, `CLOSE_WRITE,CLOSE /media/new.mp3` or `MOVED_TO,ISDIR /media/dir`.

use std::path::Path;

use super::configuration::ScanConfiguration;
use super::directory_scanner::gather_files;
use super::file_handler::IndividualFileHandler;
use super::tags::FileScanner;
use crate::events::LibraryChanged;
use crate::models::Song;
use crate::queries::songs as query;
use crate::repositories::songs;

/// One inotifywait record: its comma-separated events, a space, then the path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InotifyWatchRecord {
    events: Vec<String>,
    path: String,
}

impl InotifyWatchRecord {
    /// Parses a record. PHP fails on a record without a space too (its path is left unset).
    ///
    /// # Errors
    ///
    /// Fails when the record has no space between its events and its path.
    pub fn parse(input: &str) -> laravel::Result<Self> {
        let (events, path) = input
            .split_once(' ')
            .ok_or_else(|| laravel::Error::msg(format!("Invalid watch record: '{input}'")))?;

        Ok(Self {
            events: events.split(',').map(str::to_owned).collect(),
            path: path.to_owned(),
        })
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    /// Deleted from, or moved out of, the watched directory.
    pub fn is_deleted(&self) -> bool {
        self.has("DELETE") || self.has("MOVED_FROM")
    }

    /// Created, written, or moved to a place under the watched directory. CREATE counts because
    /// some systems report it without CLOSE_WRITE or MOVED_TO.
    pub fn is_new_or_modified(&self) -> bool {
        self.has("CLOSE_WRITE") || self.has("CREATE") || self.has("MOVED_TO")
    }

    /// Only the ISDIR flag decides, as in PHP: the path may no longer exist.
    pub fn is_directory(&self) -> bool {
        self.has("ISDIR")
    }

    fn has(&self, event: &str) -> bool {
        self.events.iter().any(|candidate| candidate == event)
    }
}

/// `WatchRecordScanner::scan`: deletes the song (or every song under the directory) a deletion
/// names, scans the file (or every media file under the directory) a creation or change names,
/// then dispatches [`LibraryChanged`], which prunes the library and invalidates its summaries.
/// A file that fails to scan is logged, not returned.
///
/// # Errors
///
/// Fails when the database fails, or a new directory can't be read.
pub async fn scan(record: &InotifyWatchRecord, config: &ScanConfiguration) -> laravel::Result<()> {
    let path = record.path();
    tracing::info!("Scanning watch record: '{path}'");

    if record.is_directory() {
        tracing::info!("'{path}' is a directory.");

        if record.is_deleted() {
            delete_directory(path).await?;
        } else if record.is_new_or_modified() {
            scan_directory(path, config).await?;
        }
    } else {
        tracing::info!("'{path}' is a file.");

        if record.is_deleted() {
            delete_file(path).await?;
        } else if record.is_new_or_modified() {
            scan_file(path, config).await;
        }
    }

    LibraryChanged.dispatch().await
}

async fn delete_file(path: &str) -> laravel::Result<()> {
    // A model delete, as PHP's `$song->delete()`, so the model's events run.
    match songs::find_one_by_path(path).await? {
        Some(song) => {
            song.delete().await?;
            tracing::info!("{path} deleted.");
        }
        None => tracing::info!("{path} doesn't exist in our database--skipping."),
    }

    Ok(())
}

async fn scan_file(path: &str, config: &ScanConfiguration) {
    let result = IndividualFileHandler::new(FileScanner::from_config())
        .handle(path, config)
        .await;

    if result.is_error() {
        tracing::warn!(
            error = result.error.as_deref().unwrap_or_default(),
            "Failed to scan {path}."
        );
    } else {
        tracing::info!("Scanned {path}");
    }
}

async fn delete_directory(path: &str) -> laravel::Result<()> {
    // A query delete, as PHP's `Song::query()->inDirectory($path)->delete()`: no model events.
    let count = query::in_directory(Song::query(), path).delete().await?;

    if count > 0 {
        tracing::info!("Deleted {count} song(s) under {path}");
    } else {
        tracing::info!("{path} is empty--no action needed.");
    }

    Ok(())
}

async fn scan_directory(path: &str, config: &ScanConfiguration) -> laravel::Result<()> {
    let mut handler = IndividualFileHandler::new(FileScanner::from_config());

    for file in gather_files(Path::new(path))? {
        handler.handle(&file.to_string_lossy(), config).await;
    }

    tracing::info!("Scanned all song(s) under {path}");

    Ok(())
}
