//! Port of `app/Services/Transcoding`: the [`Transcoder`] (ffmpeg), the strategies that find or
//! make a song's transcode and keep its `transcodes` row, and `TranscodeStrategyFactory`
//! ([`TranscodingStrategy::make`]).
//!
//! Every strategy is here: local songs, cloud songs (S3, S3 Lambda, Dropbox), whose transcodes are
//! uploaded next to them, and remote disk songs (SFTP, WebDAV), transcoded from a local copy.

mod cloud;
mod local;
mod on_scan;
mod remote;
mod transcoder;

use std::path::Path;

use laravel::cache::{self, LockTimeout};
use laravel::db::{self, col, values};
use laravel::prelude::*;
use laravel::task;

pub use on_scan::TranscodeOnScan;
pub use transcoder::{Transcoder, TranscodingFailed};

use crate::enums::SongStorageType;
use crate::helpers::{TestableIdentifier, Uuid, cache_key};
use crate::media::storage::{self, SftpStorage, WebDavStorage};
use crate::models::{Song, Transcode};

const TRANSCODE_LOCK_SECONDS: i64 = 600;
const TRANSCODE_LOCK_WAIT_SECONDS: i64 = 60;
pub const PREVIEW_BIT_RATE: i64 = 64;

/// `App\Values\Transcoding\PreviewSection`: the part of a song its preview plays, at most 30
/// seconds starting a third of the way in, without running past the end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PreviewSection {
    pub start: f64,
    pub duration: f64,
}

impl PreviewSection {
    const MAX_DURATION_SECONDS: f64 = 30.0;

    pub fn make(song_length: f64) -> Self {
        let latest_start = (song_length - Self::MAX_DURATION_SECONDS).max(0.0);

        Self {
            start: (song_length / 3.0).min(latest_start),
            duration: song_length.min(Self::MAX_DURATION_SECONDS),
        }
    }
}

/// `App\Values\Transcoding\TranscodeFileInfo`: a transcode's location and its song's storage.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TranscodeFileInfo {
    pub location: String,
    pub storage: SongStorageType,
}

/// The strategy `TranscodeStrategyFactory::make` picks for a storage type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TranscodingStrategy {
    /// `LocalTranscodingStrategy`: transcodes into `ARTIFACTS_PATH/transcodes`.
    Local,
    /// `CloudTranscodingStrategy`: uploads transcodes to the song's storage, under
    /// `transcodes/<bit rate>/`.
    Cloud,
    /// `RemoteDiskTranscodingStrategy` with the SFTP or WebDAV storage: transcodes into
    /// `ARTIFACTS_PATH/transcodes`.
    RemoteDisk(SongStorageType),
}

impl TranscodingStrategy {
    /// `TranscodeStrategyFactory::make`.
    pub fn make(storage: SongStorageType) -> Self {
        match storage {
            SongStorageType::Local => Self::Local,
            SongStorageType::S3 | SongStorageType::S3Lambda | SongStorageType::Dropbox => Self::Cloud,
            SongStorageType::Sftp | SongStorageType::WebDav => Self::RemoteDisk(storage),
        }
    }

    /// `getTranscodeLocation`: the song's transcode at `bit_rate` kb/s, made when missing or no
    /// longer valid, under the song's transcode lock: a local path, or for cloud songs the
    /// transcode's presigned URL. `local_source_path` is a copy of the song
    /// already on this machine, which the remote strategies use instead of fetching one.
    ///
    /// The work runs in its own task, so a client that goes away mid-transcode neither kills
    /// ffmpeg nor leaves the lock held, as PHP finishes the request it started.
    ///
    /// # Errors
    ///
    /// Fails when the lock isn't free within a minute (`LockTimeoutException`), or when fetching
    /// the source, transcoding or uploading fails.
    pub async fn get_transcode_location(
        self,
        song: &Song,
        bit_rate: i64,
        local_source_path: Option<&Path>,
    ) -> laravel::Result<String> {
        let lock_key = cache_key(&[&"transcode", &song.id, &bit_rate]);

        self.find_or_create_location_with_lock(lock_key, song, bit_rate, local_source_path, None)
            .await
    }

    /// `getPreviewLocation`: the song's 64 kb/s preview clip ([`PreviewSection`]), made when
    /// missing or no longer valid, under the song's preview lock.
    ///
    /// # Errors
    ///
    /// As [`get_transcode_location`](Self::get_transcode_location).
    pub async fn get_preview_location(self, song: &Song, local_source_path: Option<&Path>) -> laravel::Result<String> {
        let lock_key = cache_key(&[&"preview", &song.id]);

        self.find_or_create_location_with_lock(
            lock_key,
            song,
            PREVIEW_BIT_RATE,
            local_source_path,
            Some(PreviewSection::make(song.length)),
        )
        .await
    }

    /// `deleteTranscodeFile`: a cloud transcode's object (without a backup), else the local file.
    ///
    /// # Errors
    ///
    /// Fails when the cloud delete fails, and for a remote disk strategy given another storage
    /// (PHP's `Assert::eq`).
    pub async fn delete_transcode_file(self, location: &str, storage_type: SongStorageType) -> laravel::Result<()> {
        match self {
            Self::Cloud => {
                return storage::make_cloud(storage_type)?
                    .delete_file_with_key(location, false)
                    .await;
            }
            Self::RemoteDisk(own) if own != storage_type => {
                return Err(laravel::Error::msg(format!(
                    "Expected a value equal to {own:?}. Got: {storage_type:?}"
                )));
            }
            Self::Local | Self::RemoteDisk(_) => {}
        }

        // `File::delete`, which ignores a file that isn't there.
        let _ = std::fs::remove_file(location);
        Ok(())
    }

    async fn find_or_create_location_with_lock(
        self,
        lock_key: String,
        song: &Song,
        bit_rate: i64,
        local_source_path: Option<&Path>,
        preview_section: Option<PreviewSection>,
    ) -> laravel::Result<String> {
        let song = song.clone();
        let local_source_path = local_source_path.map(Path::to_path_buf);
        let work = task::spawn(async move {
            cache::lock(&lock_key, TRANSCODE_LOCK_SECONDS.seconds())?
                .block(TRANSCODE_LOCK_WAIT_SECONDS.seconds())
                .get(async || {
                    let source = local_source_path.as_deref();
                    match self {
                        Self::Local => {
                            local::find_or_create_transcode_location(&song, bit_rate, source, preview_section).await
                        }
                        Self::Cloud => {
                            cloud::find_or_create_transcode_location(&song, bit_rate, source, preview_section).await
                        }
                        Self::RemoteDisk(SongStorageType::Sftp) => {
                            let storage = SftpStorage::new();
                            remote::find_or_create_transcode_location(
                                &storage,
                                &song,
                                bit_rate,
                                source,
                                preview_section,
                            )
                            .await
                        }
                        Self::RemoteDisk(_) => {
                            let storage = WebDavStorage::new();
                            remote::find_or_create_transcode_location(
                                &storage,
                                &song,
                                bit_rate,
                                source,
                                preview_section,
                            )
                            .await
                        }
                    }
                })
                .await
        });

        work.await?.map_err(|error| {
            // PHP's `LockTimeoutException` is a plain 500, not the framework's 423.
            if error.is::<LockTimeout>() {
                laravel::Error::msg("Unable to acquire the transcode lock.")
            } else {
                error
            }
        })
    }
}

/// `findTranscode`: the song's transcode at `bit_rate`, its preview when `is_preview`.
///
/// # Errors
///
/// Fails when the query fails.
pub async fn find_transcode(song: &Song, bit_rate: i64, is_preview: bool) -> laravel::Result<Option<Transcode>> {
    Transcode::query()
        .filter(col("song_id").eq(song.id.to_string()))
        .filter(col("bit_rate").eq(bit_rate))
        .filter(col("is_preview").eq(is_preview))
        .first()
        .await
}

/// `createOrUpdateTranscode`: one row per song, bit rate and preview flag, as Eloquent's `upsert`
/// writes it (a new UUID and both timestamps on insert; the location, hash, size and
/// `updated_at` on update).
///
/// # Errors
///
/// Fails when the write fails.
pub async fn create_or_update_transcode(
    song: &Song,
    location_or_cloud_key: &str,
    bit_rate: i64,
    is_preview: bool,
    hash: &str,
    file_size: i64,
) -> laravel::Result<()> {
    let now = crate::models::now();

    db::table("transcodes")
        .upsert(
            values! {
                id: Uuid::generate(),
                song_id: song.id.to_string(),
                location: location_or_cloud_key,
                bit_rate: bit_rate,
                is_preview: is_preview,
                hash: hash,
                file_size: file_size,
                created_at: now,
                updated_at: now,
            },
            ["song_id", "bit_rate", "is_preview"],
            ["location", "hash", "file_size", "updated_at"],
        )
        .await?;

    Ok(())
}

/// `transcodeAndUpsert`: transcodes `tmp_source` into `destination` and records it.
///
/// # Errors
///
/// Fails when transcoding, reading the result or the write fails.
pub async fn transcode_and_upsert(
    song: &Song,
    tmp_source: &str,
    destination: &Path,
    bit_rate: i64,
    preview_section: Option<PreviewSection>,
) -> laravel::Result<()> {
    Transcoder::from_config()
        .transcode(tmp_source, destination, bit_rate, preview_section)
        .await?;
    let (hash, size) = hash_and_size(destination).await?;

    create_or_update_transcode(
        song,
        &destination.to_string_lossy(),
        bit_rate,
        preview_section.is_some(),
        &hash,
        size,
    )
    .await
}

/// `File::hash` (MD5) and `File::size`, off the async runtime.
async fn hash_and_size(path: &Path) -> laravel::Result<(String, i64)> {
    let path = path.to_path_buf();

    task::spawn_blocking(move || {
        use md5::{Digest, Md5};
        use std::io::Read;

        let mut file = std::fs::File::open(&path)?;
        let mut hasher = Md5::new();
        let mut buffer = vec![0; 1 << 16];
        let mut size: u64 = 0;
        loop {
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
            size += read as u64;
        }

        laravel::Result::Ok((
            crate::helpers::lower_hex(&hasher.finalize()),
            i64::try_from(size).unwrap_or(i64::MAX),
        ))
    })
    .await?
}

impl Transcode {
    /// `Transcode::isValid` for its song: a cloud song's transcode is in the cloud too and taken as
    /// valid; a local one must be readable, of the recorded size, and not older than the song's
    /// file.
    pub fn is_valid(&self, song: &Song) -> bool {
        if song.is_stored_on_cloud() {
            return true;
        }

        let readable_with_size = std::fs::File::open(&self.location)
            .and_then(|file| file.metadata())
            .is_ok_and(|metadata| self.file_size == i64::try_from(metadata.len()).ok());

        readable_with_size && !self.is_older_than_its_source(song)
    }

    fn is_older_than_its_source(&self, song: &Song) -> bool {
        self.updated
            .and_then(|updated| laravel::time::tz::Offset::UTC.to_timestamp(updated).ok())
            .is_some_and(|updated| updated.as_second() < song.mtime)
    }
}
