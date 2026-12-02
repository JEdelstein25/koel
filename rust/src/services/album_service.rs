//! `App\Services\AlbumService`: editing an album and merging it into another, storing a cover
//! (from a scanned file or the folder it sits in) and generating the thumbnail and small cover from
//! it.

use std::path::Path;
use std::sync::LazyLock;

use laravel::model::update;
use laravel::prelude::*;
use laravel::{cache, db};
use regex::Regex;

use crate::helpers::{cache_key, is_image};
use crate::media::image::{ImageStorage, ImageWritingConfig};
use crate::models::{Album, Song, now};
use crate::repositories::albums;
use crate::services::{favorite_service, library_summary_service, rating_service, rich_text_sanitizer};

/// `AlbumNameConflictException`'s message.
pub const NAME_CONFLICT: &str = "An album with the same name already exists for this artist.";

/// `App\Values\Album\AlbumUpdateData`.
#[derive(Clone, Debug, Default)]
pub struct AlbumUpdateData {
    pub name: String,
    /// Written as is: `None` clears the year.
    pub year: Option<i32>,
    /// `None` keeps the cover, an empty string removes it, anything else is the new image.
    pub cover: Option<String>,
    /// `None` keeps the description, an empty string removes it.
    pub description: Option<String>,
}

/// Another model already has the name an update asks for (`AlbumNameConflictException`,
/// `ArtistNameConflictException`): the one that has it.
#[derive(Debug)]
pub struct NameConflict<M>(pub M);

/// A folder's cover file: `cover.*` or `folder.*` in an image format koel reads, in any case.
static COVER_FILE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(cov|fold)er\.(jpe?g|gif|png|webp|avif)$").expect("the cover pattern is valid"));

/// The width of an album's blurred thumbnail.
const THUMBNAIL_WIDTH: u32 = 48;
const THUMBNAIL_BLUR: u32 = 10;
/// The width of an album's small cover, for lists.
const SMALL_COVER_WIDTH: u32 = 144;

/// `updateAlbum`: renames the album and sets its year, and its cover and description when given.
/// Another album of the same artist with the name in any case is a [`NameConflict`], and the album
/// is left alone.
///
/// # Errors
///
/// Fails when the database fails. A cover that can't be stored keeps the current one.
pub async fn update_album(
    album: &mut Album,
    data: AlbumUpdateData,
) -> laravel::Result<Result<(), NameConflict<Album>>> {
    let artist_id = album.artist_id.as_ref().map(ToString::to_string).unwrap_or_default();
    let existing =
        albums::find_one_by_artist_and_name_ignoring_case(&artist_id, &data.name, Some(album.id.as_str())).await?;
    if let Some(existing) = existing {
        return Ok(Err(NameConflict(existing)));
    }

    let cover = laravel::resolve::<ImageStorage>()
        .await?
        .store_optional_image(data.cover.as_deref())
        .await;

    let mut update = album.update().raw_name(data.name).year(data.year);
    if let Some(cover) = cover.attribute() {
        update = update.cover(Some(cover.to_owned()));
    }
    if let Some(description) = data.description {
        update = update.description(rich_text_sanitizer::sanitize(&description));
    }
    update.await?;

    *album = Album::find_or_fail(album.id.clone()).await?;

    Ok(Ok(()))
}

/// `mergeAlbums`: the source's songs, favorites and ratings move to the target, then the source
/// is deleted. The target keeps its own details, its cover included.
///
/// # Errors
///
/// Fails when the database fails; nothing is merged then.
pub async fn merge_albums(source: Album, target: &Album) -> laravel::Result<Album> {
    db::transaction(async move |_| {
        update!(Song::query().filter(Song::album_id.eq(source.id.clone())) {
            album_id: Some(target.id.clone()),
            album_name: Some(target.name()),
            updated: Some(now()),
        })
        .await?;
        favorite_service::transfer_favorites(&source, target).await?;
        rating_service::transfer_ratings(&source, target).await?;
        source.delete().await
    })
    .await?;
    library_summary_service::mark_library_changed().await?;

    Album::find_or_fail(target.id.clone()).await
}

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
