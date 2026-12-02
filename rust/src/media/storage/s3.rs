//! app/Services/SongStorages/S3CompatibleStorage and S3LambdaStorage.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures_util::TryStreamExt as _;
use laravel::config::filesystems::{DiskConfig, S3Disk};
use laravel::prelude::*;
use laravel::storage::{self, Disk, NotFound};
use tokio::io::AsyncReadExt as _;

use super::{
    CloudStorage, IssuesPresignedUploadUrls, PresignedUpload, S3UploadUrlSigner, SongStorage, StorageError,
    UploadReference, generate_storage_key, php_basename, temporary_local_path,
};
use crate::enums::SongStorageType;
use crate::models::{Album, Artist, Song, User};
use crate::repositories::{songs, users};
use crate::services::{album_service, license};

/// The disk S3 songs live on: config/filesystems.php's `s3`.
pub const DISK: &str = "s3";

/// Where presigned uploads land until koel accepts them.
const PENDING_UPLOAD_PREFIX: &str = "pending/";

/// How much of a file an upload reads at a time.
const UPLOAD_CHUNK_SIZE: usize = 1024 * 1024;

/// Songs in the `s3` disk's bucket, located as `s3://<bucket>/<key>`.
#[derive(Clone, Debug, Default)]
pub struct S3CompatibleStorage {
    bucket: String,
}

impl S3CompatibleStorage {
    /// The storage on the `s3` disk's bucket.
    pub fn new() -> Self {
        let bucket = match laravel::config().filesystems.disks.get(DISK) {
            Some(DiskConfig::S3(disk)) => disk.bucket.clone(),
            _ => String::new(),
        };

        Self { bucket }
    }

    /// The `s3` disk.
    ///
    /// # Errors
    ///
    /// Fails when the disk is misconfigured, such as a bucket without a name.
    pub fn disk() -> laravel::Result<Disk> {
        storage::disk(DISK)
    }

    /// The `s3` disk's configuration.
    pub fn disk_config() -> Option<S3Disk> {
        match laravel::config().filesystems.disks.get(DISK) {
            Some(DiskConfig::S3(disk)) => Some(disk.clone()),
            _ => None,
        }
    }

    /// `testSetup` on `disk`: writes a test file and deletes it.
    ///
    /// # Errors
    ///
    /// Fails when either request fails.
    pub async fn test_setup_on(disk: &Disk) -> laravel::Result<()> {
        disk.put("test.txt", "Koel test file").await?;
        disk.delete("test.txt").await?;

        Ok(())
    }

    fn location_prefix(&self) -> String {
        format!("s3://{}/", self.bucket)
    }

    /// `Str::after($location, prefix)`.
    fn key_from_location<'a>(&self, location: &'a str) -> &'a str {
        let prefix = self.location_prefix();

        location
            .find(&prefix)
            .map_or(location, |at| &location[at + prefix.len()..])
    }
}

#[async_trait]
impl SongStorage for S3CompatibleStorage {
    fn storage_type(&self) -> SongStorageType {
        SongStorageType::S3
    }

    async fn store_uploaded_file(
        &self,
        uploaded_file_path: &Path,
        uploader: &User,
    ) -> laravel::Result<UploadReference> {
        let name = php_basename(&uploaded_file_path.to_string_lossy()).to_owned();
        let key = generate_storage_key(&name, uploader);
        self.upload_to_storage(&key, uploaded_file_path).await?;

        Ok(UploadReference {
            location: format!("{}{key}", self.location_prefix()),
            local_path: uploaded_file_path.to_owned(),
            original_file_name: name,
        })
    }

    async fn undo_upload(&self, reference: &UploadReference) -> laravel::Result<()> {
        let _ = std::fs::remove_file(&reference.local_path);

        self.delete_file_with_key(self.key_from_location(&reference.location), false)
            .await
    }

    /// `location` is the key: callers pass the path within the storage.
    async fn delete(&self, location: &str, backup: bool) -> laravel::Result<()> {
        self.delete_file_with_key(location, backup).await
    }

    async fn test_setup(&self) -> laravel::Result<()> {
        Self::test_setup_on(&Self::disk()?).await
    }

    async fn local_path(&self, location: &str) -> laravel::Result<PathBuf> {
        self.copy_to_local(self.key_from_location(location)).await
    }

    /// `readFileSizeUsingFilesystem`: `None` for a missing object.
    async fn file_size(&self, path: &str) -> laravel::Result<Option<u64>> {
        match Self::disk()?.size(path).await {
            Ok(size) => Ok(Some(size)),
            Err(error) if error.is::<NotFound>() => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn as_cloud(&self) -> Option<&dyn CloudStorage> {
        Some(self)
    }

    fn as_presigning(&self) -> Option<&dyn IssuesPresignedUploadUrls> {
        Some(self)
    }
}

#[async_trait]
impl CloudStorage for S3CompatibleStorage {
    async fn upload_to_storage(&self, key: &str, path: &Path) -> laravel::Result<()> {
        let file = tokio::fs::File::open(path).await?;
        let chunks = futures_util::stream::try_unfold(file, |mut file| async move {
            let mut chunk = vec![0; UPLOAD_CHUNK_SIZE];
            let read = file.read(&mut chunk).await?;
            chunk.truncate(read);

            Ok::<_, std::io::Error>((read > 0).then(|| (storage::Bytes::from(chunk), file)))
        });

        Self::disk()?.write_stream(key, chunks).await
    }

    /// `Storage::disk('s3')->temporaryUrl($key, now()->addHour())`, signed as PHP's SDK signs it.
    async fn presigned_url(&self, key: &str) -> laravel::Result<String> {
        let now = laravel::now().timestamp();

        S3UploadUrlSigner::new()?
            .sign_download_at(key, now + 1.hours(), now)
            .await
    }

    /// `deleteUsingFilesystem`: copies the object to `backup/<key>.bak` first when `backup` (a
    /// failed copy is logged and the object deleted anyway).
    async fn delete_file_with_key(&self, key: &str, backup: bool) -> laravel::Result<()> {
        let disk = Self::disk()?;

        if backup && let Err(error) = disk.copy(key, &format!("backup/{key}.bak")).await {
            tracing::error!(key, error = %error, "Failed to backup file.");
        }

        disk.delete(key).await
    }

    /// Reads the object from the bucket into a new temporary file (PHP downloads its presigned
    /// URL; the bytes are the same).
    async fn copy_to_local(&self, key: &str) -> laravel::Result<PathBuf> {
        let local_path = temporary_local_path(key)?;
        let mut remote = Self::disk()?.read_stream(key).await?;
        let mut file = std::fs::File::create(&local_path)?;

        let copied: laravel::Result<()> = async {
            while let Some(chunk) = remote.stream.try_next().await? {
                file.write_all(&chunk)?;
            }

            Ok(())
        }
        .await;

        if let Err(error) = copied {
            let _ = std::fs::remove_file(&local_path);

            return Err(error);
        }

        Ok(local_path)
    }
}

#[async_trait]
impl IssuesPresignedUploadUrls for S3CompatibleStorage {
    /// A PUT URL for `pending/<storage key>` that lasts an hour.
    async fn presign_upload(
        &self,
        file_name: &str,
        file_size: u64,
        uploader: &User,
    ) -> laravel::Result<PresignedUpload> {
        S3UploadUrlSigner::new()?
            .sign(
                &format!("{PENDING_UPLOAD_PREFIX}{}", generate_storage_key(file_name, uploader)),
                file_size,
                laravel::now().timestamp() + 1.hours(),
            )
            .await
    }

    /// Whether `key` is a pending upload of `uploader`'s: under `pending/`, with no further path,
    /// and starting with their public ID.
    fn owns_upload_key(&self, key: &str, uploader: &User) -> bool {
        let Some(storage_key) = key.strip_prefix(PENDING_UPLOAD_PREFIX) else {
            return false;
        };

        if storage_key.contains(['/', '\\']) {
            return false;
        }

        storage_key.starts_with(&format!("{}__", uploader.public_id.as_deref().unwrap_or_default()))
    }

    fn location_from_key(&self, key: &str) -> String {
        format!("{}{}", self.location_prefix(), after_pending_prefix(key))
    }

    async fn size_of_upload(&self, key: &str) -> laravel::Result<u64> {
        Self::disk()?.size(key).await
    }

    async fn move_upload_out_of_pending(&self, key: &str) -> laravel::Result<()> {
        let moved = Self::disk()?.move_to(key, after_pending_prefix(key)).await;

        moved.map_err(|_| StorageError::UploadFailed("The uploaded file could not be stored.".into()).into())
    }
}

/// `Str::after($key, 'pending/')`.
fn after_pending_prefix(key: &str) -> &str {
    key.find(PENDING_UPLOAD_PREFIX)
        .map_or(key, |at| &key[at + PENDING_UPLOAD_PREFIX.len()..])
}

/// The legacy S3 + Lambda storage: a Lambda function reads the tags of files uploaded to the bucket
/// and calls koel, which writes songs through [`S3LambdaStorage::create_song_entry`]. koel itself
/// neither uploads nor deletes files here.
#[derive(Clone, Debug, Default)]
pub struct S3LambdaStorage {
    s3: S3CompatibleStorage,
}

/// What the Lambda function sends for a song.
#[derive(Clone, Debug, Default)]
pub struct LambdaSongEntry {
    pub bucket: String,
    pub key: String,
    pub artist_name: String,
    pub album_name: String,
    pub album_artist_name: String,
    /// The cover, when the Lambda sent a non-empty one (PHP's `if ($cover)`).
    pub cover: Option<LambdaCover>,
    pub title: String,
    pub duration: f64,
    pub track: i32,
    pub lyrics: String,
}

/// A cover the Lambda sent.
#[derive(Clone, Debug)]
pub enum LambdaCover {
    /// Its base64 `data`.
    Data(String),
    /// What PHP fails with when it reads the cover's `data`, after the artist and album exist,
    /// such as a cover without one.
    Unreadable(String),
}

impl S3LambdaStorage {
    pub fn new() -> Self {
        Self {
            s3: S3CompatibleStorage::new(),
        }
    }

    /// `createSongEntry`: creates or updates the song at `s3://<bucket>/<key>`, owned by the first
    /// admin and public, with its artist, album artist, album and cover. Returns the song, and the
    /// row as it was before when it updated one.
    ///
    /// # Errors
    ///
    /// Fails when the database fails or the cover can't be read or stored.
    pub async fn create_song_entry(&self, entry: LambdaSongEntry) -> laravel::Result<(Song, Option<Song>)> {
        let user = users::get_or_create_first_admin().await?;
        let path = Song::path_from_s3_bucket_and_key(&entry.bucket, &entry.key);
        let edition = license::edition().await?;
        let artist = Artist::get_or_create(user.id, &entry.artist_name, edition).await?;

        let album_artist = if !entry.album_artist_name.is_empty() && entry.album_artist_name != entry.artist_name {
            Artist::get_or_create(user.id, &entry.album_artist_name, edition).await?
        } else {
            artist.clone()
        };

        let mut album = Album::get_or_create(&album_artist, &entry.album_name).await?;

        match entry.cover {
            Some(LambdaCover::Data(cover)) => {
                // PHP's strict `base64_decode` gives `false`, stored as an empty image, on bad data...
                let bytes = STANDARD.decode(cover).unwrap_or_default();
                album_service::store_album_cover(&mut album, bytes).await?;
            }
            Some(LambdaCover::Unreadable(error)) => return Err(laravel::Error::msg(error)),
            None => {}
        }

        let mtime = laravel::now().timestamp().as_second();

        match songs::find_one_by_path(&path).await? {
            Some(mut song) => {
                let previous = song.clone();
                song.update()
                    .album_id(Some(album.id.clone()))
                    .artist_id(Some(artist.id.clone()))
                    .raw_title(entry.title)
                    .length(entry.duration)
                    .track(Some(entry.track))
                    .raw_lyrics(entry.lyrics)
                    .mtime(mtime)
                    .owner_id(Some(user.id))
                    .is_public(true)
                    .storage(SongStorageType::S3Lambda)
                    .await?;

                Ok((song, Some(previous)))
            }
            // PHP leaves the denormalized names NULL; naming them keeps the creating hook from
            // filling them in from the album, as it does for factories.
            None => Song::create()
                .path(path)
                .album_id(Some(album.id.clone()))
                .album_name(None::<String>)
                .artist_id(Some(artist.id.clone()))
                .artist_name(None::<String>)
                .raw_title(entry.title)
                .length(entry.duration)
                .track(Some(entry.track))
                .raw_lyrics(entry.lyrics)
                .mtime(mtime)
                .owner_id(Some(user.id))
                .is_public(true)
                .storage(SongStorageType::S3Lambda)
                .await
                .map(|song| (song, None)),
        }
    }

    /// `deleteSongEntry`: deletes the song at `s3://<bucket>/<key>`.
    ///
    /// # Errors
    ///
    /// Fails with PHP's `SongPathNotFoundException` message when there's no such song.
    pub async fn delete_song_entry(&self, bucket: &str, key: &str) -> laravel::Result<()> {
        let path = Song::path_from_s3_bucket_and_key(bucket, key);
        let song = songs::find_one_by_path(&path)
            .await?
            .ok_or_else(|| laravel::Error::msg(format!("The song at path {path} cannot be found.")))?;

        song.delete().await?;

        Ok(())
    }
}

#[async_trait]
impl SongStorage for S3LambdaStorage {
    fn storage_type(&self) -> SongStorageType {
        SongStorageType::S3Lambda
    }

    async fn store_uploaded_file(&self, _: &Path, _: &User) -> laravel::Result<UploadReference> {
        Err(StorageError::NotImplemented("Lambda storage does not support uploading.").into())
    }

    async fn undo_upload(&self, _: &UploadReference) -> laravel::Result<()> {
        Err(StorageError::NotImplemented("Lambda storage does not support uploading.").into())
    }

    async fn delete(&self, _: &str, _: bool) -> laravel::Result<()> {
        Err(StorageError::NotImplemented("Lambda storage does not support deleting from filesystem.").into())
    }

    async fn test_setup(&self) -> laravel::Result<()> {
        self.s3.test_setup().await
    }

    async fn local_path(&self, location: &str) -> laravel::Result<PathBuf> {
        self.s3.local_path(location).await
    }

    async fn file_size(&self, path: &str) -> laravel::Result<Option<u64>> {
        self.s3.file_size(path).await
    }

    fn as_cloud(&self) -> Option<&dyn CloudStorage> {
        Some(self)
    }

    fn as_presigning(&self) -> Option<&dyn IssuesPresignedUploadUrls> {
        Some(&self.s3)
    }
}

#[async_trait]
impl CloudStorage for S3LambdaStorage {
    async fn upload_to_storage(&self, key: &str, path: &Path) -> laravel::Result<()> {
        self.s3.upload_to_storage(key, path).await
    }

    async fn presigned_url(&self, key: &str) -> laravel::Result<String> {
        self.s3.presigned_url(key).await
    }

    async fn delete_file_with_key(&self, key: &str, backup: bool) -> laravel::Result<()> {
        self.s3.delete_file_with_key(key, backup).await
    }

    async fn copy_to_local(&self, key: &str) -> laravel::Result<PathBuf> {
        self.s3.copy_to_local(key).await
    }
}
