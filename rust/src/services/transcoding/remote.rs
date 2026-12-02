//! `RemoteDiskTranscodingStrategy`: transcodes a song on SFTP or WebDAV from a local copy into
//! `ARTIFACTS_PATH/transcodes`.

use std::path::Path;

use super::{PreviewSection, find_transcode, transcode_and_upsert};
use crate::helpers::{TestableIdentifier, Ulid, artifact_path};
use crate::media::storage::{RemoteDisk, RemoteDiskStorage};
use crate::models::Song;

/// The song's valid transcode, or a new one at `transcodes/<bit rate>/<ulid>.m4a` that replaces
/// the row (and deletes the file) of an invalid one. The source is `local_source_path`, which stays
/// the caller's, or else a copy downloaded for this transcode and deleted after it. A failed
/// transcode leaves no output behind.
pub(super) async fn find_or_create_transcode_location<D: RemoteDisk>(
    storage: &RemoteDiskStorage<D>,
    song: &Song,
    bit_rate: i64,
    local_source_path: Option<&Path>,
    preview_section: Option<PreviewSection>,
) -> laravel::Result<String> {
    let transcode = find_transcode(song, bit_rate, preview_section.is_some()).await?;

    if let Some(transcode) = &transcode {
        if transcode.is_valid(song) {
            return Ok(transcode.location.clone());
        }

        // The checksum failed: `File::delete`, which ignores a missing file.
        let _ = std::fs::remove_file(&transcode.location);
    }

    let downloaded_source = match local_source_path {
        Some(_) => None,
        None => Some(storage.copy_to_local(song.storage_metadata().path()).await?),
    };
    let source = local_source_path
        .or(downloaded_source.as_deref())
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();

    let destination = artifact_path(Some(&format!("transcodes/{bit_rate}/{}.m4a", Ulid::generate())), false)?;

    let result = transcode_and_upsert(song, &source, &destination, bit_rate, preview_section).await;

    if result.is_err() {
        let _ = std::fs::remove_file(&destination);
    }
    if let Some(downloaded_source) = &downloaded_source {
        let _ = std::fs::remove_file(downloaded_source);
    }
    result?;

    Ok(destination.to_string_lossy().into_owned())
}
