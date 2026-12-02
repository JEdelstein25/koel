//! `LocalTranscodingStrategy`: transcodes a local song into `ARTIFACTS_PATH/transcodes`.

use std::path::Path;

use super::{PreviewSection, Transcoder, create_or_update_transcode, find_transcode, hash_and_size};
use crate::helpers::{TestableIdentifier, Ulid, artifact_path};
use crate::models::Song;

/// The song's valid transcode, or a new one at `transcodes/<bit rate>/<ulid>.m4a` that replaces
/// the row (and deletes the file) of an invalid one. The song is local, so it is its own source.
pub(super) async fn find_or_create_transcode_location(
    song: &Song,
    bit_rate: i64,
    _local_source_path: Option<&Path>,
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

    let destination = artifact_path(Some(&format!("transcodes/{bit_rate}/{}.m4a", Ulid::generate())), false)?;
    Transcoder::from_config()
        .transcode(&song.path, &destination, bit_rate, preview_section)
        .await?;

    let (hash, size) = hash_and_size(&destination).await?;
    let location = destination.to_string_lossy().into_owned();
    create_or_update_transcode(song, &location, bit_rate, preview_section.is_some(), &hash, size).await?;

    Ok(location)
}
