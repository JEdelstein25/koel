//! Port of `App\Services\Scanners\IndividualFileHandler`.
//!
//! Handling a file has two halves so a directory scan can read files in parallel and still write
//! them one at a time, in order: [`IndividualFileHandler::prepare`] decides whether the file is
//! skipped and starts reading its tags on a blocking thread, and
//! [`IndividualFileHandler::finish`] waits for the read and writes the song.

use std::path::Path;

use laravel::task;
use tokio::task::JoinHandle;

use super::configuration::ScanConfiguration;
use super::result::ScanResult;
use super::tags::{FileScanner, ScanInformation, UnreadableMediaFile};
use crate::helpers::get_mtime;
use crate::media::analysis::AnalyzeAudioOnScan;
use crate::models::Song;
use crate::repositories::{duplicate_uploads, songs};
use crate::services::song_service::SongService;
use crate::services::transcoding::TranscodeOnScan;

/// Scans one file and writes it into the library. One handler serves a whole scan, so the
/// artists, albums and folders it resolves are remembered across files.
#[derive(Clone, Debug, Default)]
pub struct IndividualFileHandler {
    scanner: FileScanner,
    songs: SongService,
}

/// A file whose fate is decided, or whose tags are being read.
#[derive(Debug)]
pub enum Prepared {
    /// Skipped, or failed before its tags were read.
    Done(ScanResult),
    /// Its tags are being read on a blocking thread.
    Reading {
        path: String,
        read: JoinHandle<Result<ScanInformation, UnreadableMediaFile>>,
    },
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
        let prepared = self.prepare(path, config).await;

        self.finish(prepared, config).await
    }

    /// The first half of [`handle`](Self::handle): the skip checks, then the tag read, started on
    /// a blocking thread.
    pub async fn prepare(&self, path: &str, config: &ScanConfiguration) -> Prepared {
        match should_skip(path, config).await {
            Ok(true) => Prepared::Done(ScanResult::skipped(path)),
            Ok(false) => {
                let scanner = self.scanner.clone();
                let owned = path.to_owned();

                Prepared::Reading {
                    path: path.to_owned(),
                    read: task::spawn_blocking(move || scanner.scan(owned, None)),
                }
            }
            Err(error) => Prepared::Done(ScanResult::error(path, Some(error.to_string()))),
        }
    }

    /// The second half of [`handle`](Self::handle): waits for the tags and writes the song.
    pub async fn finish(&mut self, prepared: Prepared, config: &ScanConfiguration) -> ScanResult {
        let (path, read) = match prepared {
            Prepared::Done(result) => return result,
            Prepared::Reading { path, read } => (path, read),
        };

        match self.write(read, config).await {
            Ok(result) => result,
            Err(error) => ScanResult::error(path, Some(error.to_string())),
        }
    }

    async fn write(
        &mut self,
        read: JoinHandle<Result<ScanInformation, UnreadableMediaFile>>,
        config: &ScanConfiguration,
    ) -> laravel::Result<ScanResult> {
        let info = read.await.map_err(|error| laravel::Error::msg(error.to_string()))??;
        // Boxed, as are the scan's other large futures, so a debug build's poll frames stay small.
        let song = Box::pin(self.songs.create_or_update_song_from_scan(&info, config)).await?;
        Box::pin(transcode_and_analyze_song(&song, Path::new(&info.path))).await;

        Ok(ScanResult::success(info.path))
    }
}

async fn should_skip(path: &str, config: &ScanConfiguration) -> laravel::Result<bool> {
    if awaits_duplicate_decision(path).await? {
        return Ok(true);
    }

    Ok(!config.force && songs::find_mtime_by_path(path).await? == Some(get_mtime(path)))
}

/// An upload in a `__KOEL_UPLOADS_` folder that a duplicate upload record points at.
async fn awaits_duplicate_decision(path: &str) -> laravel::Result<bool> {
    Ok(path.contains("__KOEL_UPLOADS_") && duplicate_uploads::exists_at_location(path).await?)
}

/// What runs after a song is scanned or uploaded: transcoding it when koel transcodes on scan
/// (`TranscodeOnScan`) and queueing its audio analysis when that's on (`AnalyzeAudioOnScan`).
pub(crate) async fn transcode_and_analyze_song(song: &Song, path: &Path) {
    TranscodeOnScan::from_config()
        .transcode_song_if_needed(song, path)
        .await;
    AnalyzeAudioOnScan::from_config().analyze_song_if_enabled(song).await;
}
