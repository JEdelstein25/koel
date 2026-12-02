//! Port of `App\Services\Scanners\IndividualFileHandler`.

use std::path::Path;

use super::configuration::ScanConfiguration;
use super::result::ScanResult;
use super::tags::FileScanner;
use crate::helpers::get_mtime;
use crate::models::Song;
use crate::repositories::{duplicate_uploads, songs};
use crate::services::song_service::SongService;

/// Scans one file and writes it into the library. One handler serves a whole scan, so the
/// artists, albums and folders it resolves are remembered across files.
#[derive(Clone, Debug, Default)]
pub struct IndividualFileHandler {
    scanner: FileScanner,
    songs: SongService,
}

impl IndividualFileHandler {
    pub fn new(scanner: FileScanner) -> Self {
        Self {
            scanner,
            songs: SongService::new(),
        }
    }

    /// Skips an upload that waits for its owner to keep or discard it as a duplicate, and a file
    /// unchanged since its last scan unless the scan is forced; otherwise scans the file and
    /// writes its song. Any failure is the result's error.
    pub async fn handle(&mut self, path: &str, config: &ScanConfiguration) -> ScanResult {
        match self.try_handle(path, config).await {
            Ok(result) => result,
            Err(error) => ScanResult::error(path, Some(error.to_string())),
        }
    }

    async fn try_handle(&mut self, path: &str, config: &ScanConfiguration) -> laravel::Result<ScanResult> {
        if awaits_duplicate_decision(path).await? {
            return Ok(ScanResult::skipped(path));
        }

        if !config.force && songs::find_mtime_by_path(path).await? == Some(get_mtime(path)) {
            return Ok(ScanResult::skipped(path));
        }

        let info = self.scanner.scan(path, None)?;
        let song = self.songs.create_or_update_song_from_scan(&info, config).await?;
        transcode_and_analyze_song(&song, Path::new(path)).await;

        Ok(ScanResult::success(info.path))
    }
}

/// An upload in a `__KOEL_UPLOADS_` folder that a duplicate upload record points at.
async fn awaits_duplicate_decision(path: &str) -> laravel::Result<bool> {
    Ok(path.contains("__KOEL_UPLOADS_") && duplicate_uploads::exists_at_location(path).await?)
}

/// What runs after a song is scanned: transcoding it when koel transcodes on scan
/// (`TranscodeOnScan`, #45) and analyzing its audio when that's on (`AnalyzeAudioOnScan`,
/// #114). Neither is ported yet, so this does nothing.
pub(crate) async fn transcode_and_analyze_song(_song: &Song, _path: &Path) {}
