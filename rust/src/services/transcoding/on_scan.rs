use std::path::Path;

use super::TranscodingStrategy;
use crate::config::koel::Streaming;
use crate::jobs::{self, CreateSongPreview, TranscodeSong};
use crate::media::storage;
use crate::models::Song;
use crate::services::streamer;

/// app/Services/Transcoding/TranscodeOnScan.php, which the scanner and uploads call for each song
/// they write: with `TRANSCODE_ON_SCAN`, songs that need transcoding get their transcode at
/// `TRANSCODE_BIT_RATE`, and with `PREVIEWS_ON_SCAN`, songs (not episodes) get their preview.
#[derive(Clone, Debug, Default)]
pub struct TranscodeOnScan {
    /// Whether the configured storage (`STORAGE_DRIVER`, PHP's bound `SongStorage`) deletes the
    /// local copy it scanned (`MustDeleteTemporaryLocalFileAfterUpload`).
    pub transcodes_temporary_copy: bool,
    /// `koel.streaming.transcode_on_scan`.
    pub enabled: bool,
    /// `koel.streaming.previews_on_scan`.
    pub previews_enabled: bool,
    /// `koel.streaming.bitrate`.
    pub bit_rate: i64,
}

impl TranscodeOnScan {
    pub fn from_config() -> Self {
        let config = laravel::config();
        let streaming = config.section::<Streaming>();

        Self {
            transcodes_temporary_copy: storage::configured()
                .is_ok_and(|storage| storage.must_delete_temporary_local_file_after_upload()),
            enabled: streaming.transcode_on_scan,
            previews_enabled: streaming.previews_on_scan,
            bit_rate: i64::from(streaming.bitrate),
        }
    }

    /// `transcodeSongIfNeeded`. Storage that keeps songs elsewhere scans a temporary local copy,
    /// gone right after the scan, so the song is transcoded from it on the spot to save fetching
    /// it again; a file that stays on disk is left to a job. A failure is reported and the scan
    /// goes on, as PHP's `rescue()` does.
    pub async fn transcode_song_if_needed(&self, song: &Song, local_file_path: &Path) {
        if self.enabled && streamer::should_transcode(song) {
            let result = if self.transcodes_temporary_copy {
                TranscodingStrategy::make(song.storage)
                    .get_transcode_location(song, self.bit_rate, Some(local_file_path))
                    .await
                    .map(drop)
            } else {
                jobs::dispatch(TranscodeSong {
                    song: song.clone(),
                    bit_rate: self.bit_rate,
                })
                .await
            };
            report(result);
        }

        if self.previews_enabled && !song.is_episode() {
            let result = if self.transcodes_temporary_copy {
                TranscodingStrategy::make(song.storage)
                    .get_preview_location(song, Some(local_file_path))
                    .await
                    .map(drop)
            } else {
                jobs::dispatch(CreateSongPreview { song: song.clone() }).await
            };
            report(result);
        }
    }
}

fn report(result: laravel::Result<()>) {
    if let Err(error) = result {
        laravel::report(error);
    }
}
