//! The cover functions of `App\Services\AlbumService`: storing a cover (from a scanned file or
//! the folder it sits in) and generating the thumbnail and small cover from it.

use std::path::Path;
use std::sync::LazyLock;

use laravel::cache;
use laravel::model::update;
use laravel::prelude::*;
use regex::Regex;

use crate::helpers::{cache_key, is_image};
use crate::media::image::{ImageStorage, ImageWritingConfig};
use crate::models::Album;

/// A folder's cover file: `cover.*` or `folder.*` in an image format koel reads, in any case.
static COVER_FILE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(cov|fold)er\.(jpe?g|gif|png|webp|avif)$").expect("the cover pattern is valid"));

/// The width of an album's blurred thumbnail.
const THUMBNAIL_WIDTH: u32 = 48;
const THUMBNAIL_BLUR: u32 = 10;
/// The width of an album's small cover, for lists.
const SMALL_COVER_WIDTH: u32 = 144;

/// `storeAlbumCover`: stores the image (anything [`ImageStorage::store_image`] reads, such as a
/// scanned file's embedded picture or a file path) as the album's cover.
///
/// # Errors
///
/// Fails when the image can't be stored or the album can't be saved.
pub async fn store_album_cover(album: &mut Album, source: impl AsRef<[u8]>) -> laravel::Result<String> {
    let file_name = laravel::resolve::<ImageStorage>()
        .await?
        .store_image(source, None, None)
        .await?;
    update!(album {
        cover: Some(file_name.clone())
    })
    .await?;

    Ok(file_name)
}

/// `trySetAlbumCoverFromDirectory`: gives the album the folder's cover file, if it has one that is
/// an image. Which file that is stays cached for a day, as listing a folder can be slow; a cached
/// file that has gone since is looked up again.
///
/// # Errors
///
/// Fails when the folder can't be listed, or the cover can't be stored.
pub async fn try_set_album_cover_from_directory(album: &mut Album, directory: &Path) -> laravel::Result<()> {
    let key = cache_key(&[&directory.display(), &"cover"]);
    let mut cover = find_cached_cover_in_directory(&key, directory).await?;

    if cover.as_deref().is_some_and(|cover| !Path::new(cover).exists()) {
        cache::forget(&key).await?;
        cover = find_cached_cover_in_directory(&key, directory).await?;
    }

    if let Some(cover) = cover.filter(|cover| is_image(cover)) {
        store_album_cover(album, cover.as_bytes()).await?;
    }

    Ok(())
}

/// The first cover file directly in the folder, in the order the folder lists its files. Like
/// PHP's `Cache::remember`, a folder without one isn't cached.
async fn find_cached_cover_in_directory(key: &str, directory: &Path) -> laravel::Result<Option<String>> {
    if let Some(cover) = cache::get::<String>(key).await? {
        return Ok(Some(cover));
    }

    let mut found = None;
    for entry in std::fs::read_dir(directory)? {
        let path = entry?.path();
        let name = path.file_name().map(|name| name.to_string_lossy().into_owned());
        if name.is_some_and(|name| COVER_FILE.is_match(&name)) && path.is_file() {
            found = Some(path.to_string_lossy().into_owned());
            break;
        }
    }

    if let Some(cover) = &found {
        cache::put(key, cover, 24.hours()).await?;
    }

    Ok(found)
}

/// `generateAlbumThumbnail`: a small blurred copy of the cover under the cover's `_thumb` name.
///
/// # Errors
///
/// Fails when the album has no stored cover, or the thumbnail can't be stored.
pub async fn generate_album_thumbnail(album: &Album) -> laravel::Result<String> {
    let storage = laravel::resolve::<ImageStorage>().await?;
    let cover = stored_cover(&storage, album).await?;
    let thumbnail = album.thumbnail().unwrap_or_default();
    let config = ImageWritingConfig {
        max_width: THUMBNAIL_WIDTH,
        blur: Some(THUMBNAIL_BLUR),
        ..ImageWritingConfig::default()
    };

    storage.store_image(cover, Some(config), Some(&thumbnail)).await
}

/// `generateAlbumSmallCover`: a copy of the cover for lists, saved without the album's events, as
/// PHP's `saveQuietly` does.
///
/// # Errors
///
/// Fails when the album has no stored cover, or the small cover can't be stored or saved.
pub async fn generate_album_small_cover(album: &mut Album) -> laravel::Result<()> {
    let storage = laravel::resolve::<ImageStorage>().await?;
    let cover = stored_cover(&storage, album).await?;
    let config = ImageWritingConfig {
        max_width: SMALL_COVER_WIDTH,
        ..ImageWritingConfig::default()
    };
    let small_cover = storage.store_image(cover, Some(config), None).await?;

    update!(album {
        small_cover: Some(small_cover)
    })
    .quietly()
    .await?;

    Ok(())
}

async fn stored_cover(storage: &ImageStorage, album: &Album) -> laravel::Result<laravel::storage::Bytes> {
    storage
        .get(album.cover.as_deref())
        .await?
        .ok_or_else(|| laravel::Error::msg(format!("Album {} has no stored cover", album.id)))
}
