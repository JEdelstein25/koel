//! `CloudTranscodingStrategy`: transcodes a song on S3, S3 Lambda or Dropbox into a temporary file,
//! uploads it next to the song under `transcodes/<bit rate>/<ulid>.m4a`, and hands out its
//! presigned URL.

use std::path::Path;

use super::{PreviewSection, Transcoder, create_or_update_transcode, find_transcode, hash_and_size};
use crate::helpers::{TestableIdentifier, Ulid, artifact_path};
use crate::media::storage::{self, CloudStorage};
use crate::models::Song;

/// The presigned URL of the song's transcode, made and uploaded first when there is no row. A cloud
/// transcode is taken as valid, so an existing row is never checked.
pub(super) async fn find_or_create_transcode_location(
    song: &Song,
    bit_rate: i64,
    local_source_path: Option<&Path>,
    preview_section: Option<PreviewSection>,
) -> laravel::Result<String> {
    let storage = storage::make_cloud(song.storage)?;

    let key = match find_transcode(song, bit_rate, preview_section.is_some()).await? {
        Some(transcode) => transcode.location,
        None => create_transcode(&*storage, song, bit_rate, local_source_path, preview_section).await?,
    };

    storage.presigned_url(&key).await
}

/// `createTranscode`: transcodes from `local_source_path`, else from the song's presigned URL, into
/// `tmp/<ulid>.m4a`, uploads that, and records the key only once the upload succeeded, so a row
/// always names an object that exists. The temporary file goes either way.
async fn create_transcode(
    storage: &dyn CloudStorage,
    song: &Song,
    bit_rate: i64,
    local_source_path: Option<&Path>,
    preview_section: Option<PreviewSection>,
) -> laravel::Result<String> {
    let tmp_destination = artifact_path(Some(&format!("tmp/{}.m4a", Ulid::generate())), true)?;

    let source = match local_source_path {
        Some(path) => path.to_string_lossy().into_owned(),
        None => storage.presigned_url(song.storage_metadata().path()).await?,
    };
    Transcoder::from_config()
        .transcode(&source, &tmp_destination, bit_rate, preview_section)
        .await?;

    let key = format!("transcodes/{bit_rate}/{}.m4a", Ulid::generate());

    let uploaded: laravel::Result<()> = async {
        storage.upload_to_storage(&key, &tmp_destination).await?;
        let (hash, size) = hash_and_size(&tmp_destination).await?;

        create_or_update_transcode(song, &key, bit_rate, preview_section.is_some(), &hash, size).await
    }
    .await;

    // `File::delete`, which ignores a missing file.
    let _ = std::fs::remove_file(&tmp_destination);
    uploaded?;

    Ok(key)
}
