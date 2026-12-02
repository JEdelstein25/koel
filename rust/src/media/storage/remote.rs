//! app/Services/SongStorages/RemoteDiskStorage: songs on a disk Laravel Rust has no driver for
//! (SFTP and WebDAV), located as `<disk>://<path>`.

use std::path::{Path, PathBuf};

use async_trait::async_trait;

use super::{SongStorage, UploadReference, generate_storage_key, php_basename, temporary_local_path};
use crate::enums::SongStorageType;
use crate::models::User;

/// The file operations a remote disk offers: what PHP's storage reads from Flysystem's adapter.
#[async_trait]
pub trait RemoteDisk: Send + Sync {
    /// The disk's name, which is also its locations' scheme (`sftp`, `webdav`).
    fn name(&self) -> &'static str;

    fn storage_type(&self) -> SongStorageType;

    /// Writes `contents` to `path`, creating its parent directories.
    async fn put(&self, path: &str, contents: Vec<u8>) -> laravel::Result<()>;

    /// Writes the local file to `path`. Reads it into memory unless the disk streams.
    async fn put_file(&self, path: &str, local_path: &Path) -> laravel::Result<()> {
        self.put(path, tokio::fs::read(local_path).await?).await
    }

    /// Writes the file at `path` to `local_path`.
    async fn read_to(&self, path: &str, local_path: &Path) -> laravel::Result<()>;

    /// Deletes the file; a missing file is no error.
    async fn delete(&self, path: &str) -> laravel::Result<()>;

    async fn copy(&self, from: &str, to: &str) -> laravel::Result<()>;

    /// The file's size, or `None` when it can't be read (such as a missing file).
    async fn size(&self, path: &str) -> laravel::Result<Option<u64>>;
}

/// A song storage on a [`RemoteDisk`]. Uploads keep the local file; callers delete it afterwards.
pub struct RemoteDiskStorage<D> {
    disk: D,
}

impl<D: RemoteDisk> RemoteDiskStorage<D> {
    pub fn on(disk: D) -> Self {
        Self { disk }
    }

    pub fn disk(&self) -> &D {
        &self.disk
    }

    fn location_prefix(&self) -> String {
        format!("{}://", self.disk.name())
    }

    /// `Str::after($location, prefix)`.
    fn strip_location_prefix<'a>(&self, location: &'a str) -> &'a str {
        let prefix = self.location_prefix();

        location
            .find(&prefix)
            .map_or(location, |at| &location[at + prefix.len()..])
    }

    /// `copyToLocal`: the file at `path` in a new temporary local file.
    ///
    /// # Errors
    ///
    /// Fails when the file can't be read; nothing is left behind locally.
    pub async fn copy_to_local(&self, path: &str) -> laravel::Result<PathBuf> {
        let local_path = temporary_local_path(path)?;

        if let Err(error) = self.disk.read_to(path, &local_path).await {
            let _ = std::fs::remove_file(&local_path);

            return Err(error);
        }

        Ok(local_path)
    }

    /// `getReusableLocalCopy`: one local copy of `path` that streams and transcodes share (see
    /// [`super::reusable_local_copy`]).
    ///
    /// # Errors
    ///
    /// Fails when another process holds the copy's lock for two minutes, or the copy fails.
    pub async fn reusable_local_copy(&self, path: &str) -> laravel::Result<PathBuf> {
        super::reusable_local_copy(self.disk.name(), path, || self.copy_to_local(path)).await
    }
}

#[async_trait]
impl<D: RemoteDisk> SongStorage for RemoteDiskStorage<D> {
    fn storage_type(&self) -> SongStorageType {
        self.disk.storage_type()
    }

    async fn store_uploaded_file(
        &self,
        uploaded_file_path: &Path,
        uploader: &User,
    ) -> laravel::Result<UploadReference> {
        let name = php_basename(&uploaded_file_path.to_string_lossy()).to_owned();
        let path = generate_storage_key(&name, uploader);
        self.disk.put_file(&path, uploaded_file_path).await?;

        Ok(UploadReference {
            location: format!("{}{path}", self.location_prefix()),
            local_path: uploaded_file_path.to_owned(),
            original_file_name: name,
        })
    }

    async fn undo_upload(&self, reference: &UploadReference) -> laravel::Result<()> {
        let _ = std::fs::remove_file(&reference.local_path);

        self.delete(self.strip_location_prefix(&reference.location), false)
            .await
    }

    /// Copies the file to `<path>.bak` first when `backup` (a failed copy is logged and the file
    /// deleted anyway).
    async fn delete(&self, location: &str, backup: bool) -> laravel::Result<()> {
        if backup && let Err(error) = self.disk.copy(location, &format!("{location}.bak")).await {
            tracing::error!(key = location, error = %error, "Failed to backup file.");
        }

        self.disk.delete(location).await
    }

    async fn test_setup(&self) -> laravel::Result<()> {
        self.disk.put("test.txt", b"Koel test file".to_vec()).await?;
        self.disk.delete("test.txt").await
    }

    async fn local_path(&self, location: &str) -> laravel::Result<PathBuf> {
        self.copy_to_local(self.strip_location_prefix(location)).await
    }

    async fn file_size(&self, path: &str) -> laravel::Result<Option<u64>> {
        self.disk.size(path).await
    }
}
