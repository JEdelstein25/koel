//! Port of `App\Services\Image\LegacyArtworkMigrator`: koel before v7 kept artwork in
//! `public/img/storage`; `koel:init` moves it onto the `images` disk.

use std::path::{Path, PathBuf};

use super::ImageStorage;
use super::storage::key;
use crate::helpers::public_path;

/// Where pre-v7 artwork lives, in the public directory.
pub const LEGACY_DIR: &str = "img/storage";

fn legacy_directory() -> PathBuf {
    public_path().join(LEGACY_DIR)
}

pub fn has_legacy_directory() -> bool {
    legacy_directory().is_dir()
}

/// How many legacy images are waiting, nested ones included.
pub fn pending_count() -> usize {
    if has_legacy_directory() {
        all_files(&legacy_directory()).len()
    } else {
        0
    }
}

/// Copies every legacy image onto the disk, keeping what the disk already has under that name, and
/// deletes each original once it's there; the directory goes when they all made it. Returns whether
/// every image made it across.
///
/// # Errors
///
/// Fails when the `images` disk is misconfigured.
pub async fn migrate() -> laravel::Result<bool> {
    if !has_legacy_directory() {
        return Ok(true);
    }

    let root = legacy_directory();
    let disk = ImageStorage::disk()?;
    let mut migrated = true;

    for file in all_files(&root) {
        let relative = file
            .strip_prefix(&root)
            .expect("the file is under the legacy directory")
            .to_string_lossy()
            .into_owned();
        let key = key(&relative);

        let stored = disk.exists(&key).await.unwrap_or(false)
            || match tokio::fs::read(&file).await {
                Ok(contents) => disk.put(&key, contents).await.is_ok(),
                Err(_) => false,
            };

        migrated = stored && tokio::fs::remove_file(&file).await.is_ok() && migrated;
    }

    if migrated {
        // A leftover empty directory doesn't matter...
        let _ = tokio::fs::remove_dir_all(&root).await;
    }

    Ok(migrated)
}

/// Every file under `directory`, following symbolic links and skipping hidden ones, as
/// `File::allFiles` does.
fn all_files(directory: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let Ok(entries) = std::fs::read_dir(directory) else {
        return files;
    };

    for entry in entries.flatten() {
        let path = entry.path();

        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }

        if path.is_dir() {
            files.extend(all_files(&path));
        } else if path.is_file() {
            files.push(path);
        }
    }

    files.sort();
    files
}
