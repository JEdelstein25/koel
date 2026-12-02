//! Song storage: app/Services/SongStorages. Each song's file lives in the storage its `storage`
//! column names; [`make`] returns that storage and [`configured`] the one `STORAGE_DRIVER` picks for
//! new uploads.
//!
//! Local and S3-compatible storage (with S3 Lambda's song entries) are here. SFTP, WebDAV and
//! Dropbox come with #110: until then [`make`] refuses them with [`StorageError::NotPorted`], and
//! [`reusable_local_copy`] is the lock-and-reuse part of PHP's `RemoteDiskStorage` they build on.

mod local;
mod presigner;
mod s3;

use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use async_trait::async_trait;
use laravel::cache;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

pub use local::LocalStorage;
pub use presigner::S3UploadUrlSigner;
pub use s3::{LambdaCover, LambdaSongEntry, S3CompatibleStorage, S3LambdaStorage};

use crate::config::koel::Koel;
use crate::enums::SongStorageType;
use crate::helpers::{TestableIdentifier, Ulid, artifact_path, cache_key};
use crate::models::{Song, User};
use crate::values::SongStorageMetadata;

/// The failures PHP raises as their own exceptions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageError {
    /// `MediaPathNotSetException`.
    MediaPathNotSet,
    /// `KoelPlusRequiredException` from `assertSupported`.
    PlusRequired,
    /// `NonCloudStorageException`.
    NonCloudStorage(SongStorageType),
    /// `SongUploadFailedException`.
    UploadFailed(String),
    /// `MethodNotImplementedException`.
    NotImplemented(&'static str),
    /// A driver the Rust app doesn't have yet (SFTP, WebDAV and Dropbox, #110).
    NotPorted(SongStorageType),
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MediaPathNotSet => f.write_str("The media path is not set."),
            Self::PlusRequired => f.write_str("The storage driver is only supported in Koel Plus."),
            Self::NonCloudStorage(storage) => write!(f, "Not a cloud storage type: {}.", storage.value()),
            Self::UploadFailed(message) => f.write_str(message),
            Self::NotImplemented(message) => f.write_str(message),
            Self::NotPorted(storage) => write!(
                f,
                "The {} storage driver is not available in the Rust app yet.",
                storage.value()
            ),
        }
    }
}

impl std::error::Error for StorageError {}

/// What storing an upload returns: app/Values/UploadReference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UploadReference {
    /// What goes in `songs.path`: the local path, or the location with its storage's prefix.
    pub location: String,
    /// The local (maybe temporary) file, for reading tags and cleaning up.
    pub local_path: PathBuf,
    /// The file's name as uploaded.
    pub original_file_name: String,
}

/// A presigned direct upload: app/Values/PresignedUpload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresignedUpload {
    pub key: String,
    pub url: String,
    /// Headers the client must send with the PUT.
    pub headers: Vec<(String, String)>,
    pub expires_at: Timestamp,
}

impl PresignedUpload {
    /// `toArray()`: `expires_at` as Carbon's `toIso8601String` in UTC.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "key": self.key,
            "url": self.url,
            "headers": self.headers.iter().map(|(name, value)| (name.clone(), value.clone().into())).collect::<serde_json::Map<String, serde_json::Value>>(),
            "expires_at": self.expires_at.strftime("%Y-%m-%dT%H:%M:%S+00:00").to_string(),
        })
    }
}

/// A file to delete: app/Values/Song/SongFileInfo. `location` is the path within the storage (the
/// key for S3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SongFileInfo {
    pub location: String,
    pub storage: SongStorageType,
}

impl SongFileInfo {
    pub fn new(location: impl Into<String>, storage: SongStorageType) -> Self {
        Self {
            location: location.into(),
            storage,
        }
    }

    /// `fromLocation`: a `songs.path` value reduced to the path within its storage.
    pub fn from_location(location: &str, storage: SongStorageType) -> Self {
        Self::new(SongStorageMetadata::from_location(storage, location).path(), storage)
    }

    pub fn from_song(song: &Song) -> Self {
        Self::from_location(&song.path, song.storage)
    }
}

/// app/Services/SongStorages/SongStorage.
#[async_trait]
pub trait SongStorage: Send + Sync {
    fn storage_type(&self) -> SongStorageType;

    /// Moves an uploaded file into the storage.
    async fn store_uploaded_file(&self, uploaded_file_path: &Path, uploader: &User)
    -> laravel::Result<UploadReference>;

    async fn undo_upload(&self, reference: &UploadReference) -> laravel::Result<()>;

    /// Deletes a file, given its path within the storage, keeping a backup copy when `backup`.
    async fn delete(&self, location: &str, backup: bool) -> laravel::Result<()>;

    /// Checks that the storage can be written.
    async fn test_setup(&self) -> laravel::Result<()>;

    /// A local copy of the file at `location` (the file itself for local storage).
    async fn local_path(&self, location: &str) -> laravel::Result<PathBuf>;

    /// The file's size, or `None` when it can't be read.
    async fn file_size(&self, path: &str) -> laravel::Result<Option<u64>>;

    /// Whether files copied to a temporary local path for an upload must be deleted afterwards:
    /// PHP's `MustDeleteTemporaryLocalFileAfterUpload`.
    fn must_delete_temporary_local_file_after_upload(&self) -> bool {
        true
    }

    /// The storage's cloud operations, when it is one: PHP's `CloudStorage`.
    fn as_cloud(&self) -> Option<&dyn CloudStorage> {
        None
    }

    /// The storage's direct uploads, when it takes them: PHP's `IssuesPresignedUploadUrls`.
    fn as_presigning(&self) -> Option<&dyn IssuesPresignedUploadUrls> {
        None
    }

    /// `assertSupported`: fails with [`StorageError::PlusRequired`] on Community for drivers other
    /// than local and S3 Lambda.
    async fn assert_supported(&self) -> laravel::Result<()> {
        if self.storage_type().supported().await? {
            Ok(())
        } else {
            Err(StorageError::PlusRequired.into())
        }
    }

    /// `getOriginalFileName`: the file name without the `<public id>__<ULID>__` prefix storage keys
    /// carry.
    fn original_file_name(&self, location: &str) -> String {
        original_file_name(location)
    }
}

/// app/Services/SongStorages/CloudStorage: a storage that holds files under keys and hands out
/// presigned download URLs.
#[async_trait]
pub trait CloudStorage: SongStorage {
    async fn upload_to_storage(&self, key: &str, path: &Path) -> laravel::Result<()>;

    /// A URL that downloads the file for an hour.
    async fn presigned_url(&self, key: &str) -> laravel::Result<String>;

    async fn delete_file_with_key(&self, key: &str, backup: bool) -> laravel::Result<()>;

    /// Copies the file to a new temporary local path and returns it.
    async fn copy_to_local(&self, key: &str) -> laravel::Result<PathBuf>;
}

/// app/Services/SongStorages/Contracts/IssuesPresignedUploadUrls.
#[async_trait]
pub trait IssuesPresignedUploadUrls: Send + Sync {
    async fn presign_upload(
        &self,
        file_name: &str,
        file_size: u64,
        uploader: &User,
    ) -> laravel::Result<PresignedUpload>;

    fn owns_upload_key(&self, key: &str, uploader: &User) -> bool;

    fn location_from_key(&self, key: &str) -> String;

    async fn size_of_upload(&self, key: &str) -> laravel::Result<u64>;

    async fn move_upload_out_of_pending(&self, key: &str) -> laravel::Result<()>;
}

/// `SongStorageFactory::make`: the storage a song's `storage` column names.
///
/// # Errors
///
/// Fails with [`StorageError::NotPorted`] for SFTP, WebDAV and Dropbox until #110 adds them.
pub fn make(storage: SongStorageType) -> laravel::Result<Box<dyn SongStorage>> {
    Ok(match storage {
        SongStorageType::Local => Box::new(LocalStorage),
        SongStorageType::S3 => Box::new(S3CompatibleStorage::new()),
        SongStorageType::S3Lambda => Box::new(S3LambdaStorage::new()),
        SongStorageType::Sftp | SongStorageType::WebDav | SongStorageType::Dropbox => {
            return Err(StorageError::NotPorted(storage).into());
        }
    })
}

/// `CloudStorageFactory::make`.
///
/// # Errors
///
/// Fails with [`StorageError::NonCloudStorage`] for local and SFTP (and WebDAV) storage, and with
/// [`StorageError::NotPorted`] for Dropbox until #110 adds it.
pub fn make_cloud(storage: SongStorageType) -> laravel::Result<Box<dyn CloudStorage>> {
    Ok(match storage {
        SongStorageType::S3 => Box::new(S3CompatibleStorage::new()),
        SongStorageType::S3Lambda => Box::new(S3LambdaStorage::new()),
        SongStorageType::Dropbox => return Err(StorageError::NotPorted(storage).into()),
        SongStorageType::Local | SongStorageType::Sftp | SongStorageType::WebDav => {
            return Err(StorageError::NonCloudStorage(storage).into());
        }
    })
}

/// The storage `STORAGE_DRIVER` picks, as `SongStorageServiceProvider` binds `SongStorage`:
/// anything but `s3`, `dropbox`, `sftp` and `webdav` is local.
///
/// # Errors
///
/// Fails as [`make`] does.
pub fn configured() -> laravel::Result<Box<dyn SongStorage>> {
    make(configured_type())
}

/// The storage type `STORAGE_DRIVER` names.
pub fn configured_type() -> SongStorageType {
    match laravel::config().section::<Koel>().storage_driver.as_str() {
        "s3" => SongStorageType::S3,
        "dropbox" => SongStorageType::Dropbox,
        "sftp" => SongStorageType::Sftp,
        "webdav" => SongStorageType::WebDav,
        _ => SongStorageType::Local,
    }
}

/// `generateStorageKey`: `<public id>__<ULID>__<file name>`, without any directory the name came
/// with (forward or back slashes).
pub fn generate_storage_key(file_name: &str, uploader: &User) -> String {
    format!(
        "{}__{}__{}",
        uploader.public_id.as_deref().unwrap_or_default(),
        Ulid::generate(),
        base_name(file_name)
    )
}

/// `getOriginalFileName`: strips `/^[^_]+__[^_]+__(?=.)/` from the location's file name.
pub fn original_file_name(location: &str) -> String {
    let stored = base_name(location);

    let stripped = (|| {
        let (public_id, rest) = stored.split_once("__")?;
        let (ulid, name) = rest.split_once("__")?;
        let plain = |part: &str| !part.is_empty() && !part.contains('_');

        (plain(public_id) && plain(ulid) && !name.is_empty()).then_some(name)
    })();

    stripped.unwrap_or(stored).to_owned()
}

/// `generateTemporaryLocalPath`: a new path under the artifacts' `tmp` directory, which it creates.
///
/// # Errors
///
/// Fails when the directory can't be created.
pub fn temporary_local_path(remote_path: &str) -> laravel::Result<PathBuf> {
    Ok(artifact_path(
        Some(&format!("tmp/{}_{}", Ulid::generate(), php_basename(remote_path))),
        true,
    )?)
}

/// How long a reusable local copy is locked while one process makes it, and how long another
/// waits for it.
const LOCAL_COPY_LOCK_SECONDS: i64 = 600;
const LOCAL_COPY_LOCK_WAIT_SECONDS: i64 = 120;

/// `RemoteDiskStorage::getReusableLocalCopy`: one local copy of `path` on `disk` that streams and
/// transcodes share, at `tmp/stream_<sha1(disk:path)>_<name>` under the artifacts path. The first
/// caller makes it with `copy_to_local` (which returns a new temporary file) while holding a cache
/// lock; callers that find it touch it, so cleanup keeps it while it's used.
///
/// # Errors
///
/// Fails when the lock isn't free within two minutes, or when the copy fails.
pub async fn reusable_local_copy<F, Fut>(disk: &str, path: &str, copy_to_local: F) -> laravel::Result<PathBuf>
where
    F: FnOnce() -> Fut + Send,
    Fut: Future<Output = laravel::Result<PathBuf>> + Send,
{
    let lock = cache::lock(
        &cache_key(&[&"reusable local copy", &disk, &path]),
        LOCAL_COPY_LOCK_SECONDS.seconds(),
    )?;
    lock.block(LOCAL_COPY_LOCK_WAIT_SECONDS.seconds()).await?;

    let result = find_or_create_reusable_local_copy(disk, path, copy_to_local).await;
    lock.release().await?;

    result
}

async fn find_or_create_reusable_local_copy<F, Fut>(
    disk: &str,
    path: &str,
    copy_to_local: F,
) -> laravel::Result<PathBuf>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = laravel::Result<PathBuf>>,
{
    let hash = hex(&Sha1::digest(format!("{disk}:{path}")));
    let reusable = artifact_path(Some(&format!("tmp/stream_{hash}_{}", php_basename(path))), true)?;

    if reusable.exists() {
        std::fs::File::options()
            .append(true)
            .open(&reusable)?
            .set_modified(SystemTime::now())?;

        return Ok(reusable);
    }

    move_file(&copy_to_local().await?, &reusable)?;

    Ok(reusable)
}

/// `basename(str_replace('\\', '/', $name))`.
fn base_name(name: &str) -> &str {
    name.rsplit(['/', '\\']).next().unwrap_or(name)
}

/// PHP's `basename` on Linux: the last `/`-separated segment, ignoring trailing slashes.
fn php_basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    trimmed.rsplit('/').next().unwrap_or(trimmed)
}

/// `File::move`: a rename, or a copy and delete across filesystems, as PHP's `rename` does.
fn move_file(from: &Path, to: &Path) -> std::io::Result<()> {
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }

    std::fs::copy(from, to)?;
    std::fs::remove_file(from)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
