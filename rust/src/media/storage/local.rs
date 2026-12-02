//! app/Services/SongStorages/LocalStorage.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use sha1::{Digest, Sha1};

use super::{SongStorage, StorageError, UploadReference, hex, move_file, php_basename};
use crate::enums::SongStorageType;
use crate::helpers::{TestableIdentifier, Ulid, php};
use crate::models::{Setting, User};

/// Files in the media path; an upload goes to the uploader's `__KOEL_UPLOADS_$<id>__` directory.
/// A song's location is its path.
#[derive(Clone, Copy, Debug, Default)]
pub struct LocalStorage;

impl LocalStorage {
    /// The `media_path` setting, when set.
    async fn media_path() -> laravel::Result<Option<String>> {
        Ok(Setting::get("media_path", None)
            .await?
            .and_then(|value| value.as_str().map(str::to_owned))
            .filter(|path| php::truthy(path)))
    }

    async fn upload_directory(uploader: &User) -> laravel::Result<String> {
        let media_path = Self::media_path().await?.ok_or(StorageError::MediaPathNotSet)?;
        let directory = format!("{media_path}/__KOEL_UPLOADS_${}__/", uploader.id);
        std::fs::create_dir_all(&directory)?;

        Ok(directory)
    }

    /// The upload directory and the file's name, or the name behind a 6-character hash when a file
    /// of that name is there: a readable name whenever possible.
    async fn destination(source: &Path, uploader: &User) -> laravel::Result<String> {
        let directory = Self::upload_directory(uploader).await?;
        let name = php_basename(&source.to_string_lossy()).to_owned();

        if !Path::new(&format!("{directory}{name}")).exists() {
            return Ok(format!("{directory}{name}"));
        }

        let hash = hex(&Sha1::digest(Ulid::generate()));

        Ok(format!("{directory}{}_{name}", &hash[..6]))
    }
}

#[async_trait]
impl SongStorage for LocalStorage {
    fn storage_type(&self) -> SongStorageType {
        SongStorageType::Local
    }

    async fn store_uploaded_file(
        &self,
        uploaded_file_path: &Path,
        uploader: &User,
    ) -> laravel::Result<UploadReference> {
        let destination = Self::destination(uploaded_file_path, uploader).await?;
        move_file(uploaded_file_path, Path::new(&destination))?;

        // The location and the local path are the same file.
        Ok(UploadReference {
            location: destination.clone(),
            local_path: destination.into(),
            original_file_name: php_basename(&uploaded_file_path.to_string_lossy()).to_owned(),
        })
    }

    async fn undo_upload(&self, reference: &UploadReference) -> laravel::Result<()> {
        // `File::delete` ignores a file that's already gone.
        let _ = std::fs::remove_file(&reference.local_path);

        Ok(())
    }

    async fn delete(&self, location: &str, backup: bool) -> laravel::Result<()> {
        if backup {
            std::fs::rename(location, format!("{location}.bak"))
                .map_err(|_| laravel::Error::msg(format!("Failed to back up song file: {location}")))?;
        } else {
            std::fs::remove_file(location)
                .map_err(|_| laravel::Error::msg(format!("Failed to delete song file: {location}")))?;
        }

        Ok(())
    }

    async fn test_setup(&self) -> laravel::Result<()> {
        let media_path = Self::media_path().await?.unwrap_or_default();

        if php::truthy(&media_path) && is_readable_and_writable(Path::new(&media_path)) {
            return Ok(());
        }

        Err(laravel::Error::msg(format!(
            "The media path {media_path} is not readable or writable."
        )))
    }

    async fn local_path(&self, location: &str) -> laravel::Result<PathBuf> {
        Ok(location.into())
    }

    async fn file_size(&self, path: &str) -> laravel::Result<Option<u64>> {
        Ok(std::fs::metadata(path)
            .ok()
            .filter(std::fs::Metadata::is_file)
            .map(|metadata| metadata.len()))
    }

    fn must_delete_temporary_local_file_after_upload(&self) -> bool {
        false
    }
}

/// PHP's `is_readable` and `is_writable` for a directory: it can be listed, and a file can be
/// made in it (and is removed again).
fn is_readable_and_writable(path: &Path) -> bool {
    if std::fs::read_dir(path).is_err() {
        return false;
    }

    let probe = path.join(format!(".koel-write-test-{}", Ulid::generate()));
    let writable = std::fs::File::create_new(&probe).is_ok();
    let _ = std::fs::remove_file(&probe);

    writable
}
