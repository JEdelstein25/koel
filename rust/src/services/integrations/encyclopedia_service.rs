//! Port of `App\Services\Integrations\EncyclopediaService`, `App\Services\Contracts\Encyclopedia`
//! and `NullEncyclopedia`: the album and artist information the information routes, Subsonic's
//! `getAlbumInfo2`/`getArtistInfo2` and the AI tools show.
//!
//! The entry comes from the application's [`Encyclopedia`]: Last.fm when it's enabled, else
//! MusicBrainz, else nothing. MusicBrainz identifiers are stored first whatever the encyclopedia.
//! The merged entry stays in the default cache a week when the encyclopedia knew the album or
//! artist and a day when it didn't. A missing cover or artist image is fetched and stored, and the
//! album's or artist's own description, cover or image is shown over what was fetched.
//!
//! When no MusicBrainz request slot is free, the request answers with an empty entry and a queued
//! [`FetchAlbumInformation`] or [`FetchArtistInformation`] job fills the cache in later, if a
//! queue other than `sync` runs.

use async_trait::async_trait;
use laravel::cache;
use laravel::container::Inject;
use laravel::model::update;
use laravel::prelude::*;
use laravel::time::Span;

use super::musicbrainz_rate_limiter::{MusicBrainzBusy, MusicBrainzRateLimiter};
use super::{cover_art_archive, lastfm_service, mbid, musicbrainz, musicbrainz_enabled, wikidata};
use crate::helpers::{cache_key, image_storage_url, php};
use crate::jobs::{FetchAlbumInformation, FetchArtistInformation};
use crate::media::image::ImageStorage;
use crate::models::{Album, Artist};
use crate::services::{album_service, spotify};
use crate::values::{AlbumInformation, ArtistInformation, Text};

/// `App\Services\Contracts\Encyclopedia`: where album and artist entries come from. The
/// application's is [`ConfiguredEncyclopedia`] (registered in `src/app.rs`); tests swap in their
/// own with `app.swap_as(Arc::new(..) as Arc<dyn Encyclopedia>)`.
#[async_trait]
pub trait Encyclopedia: Send + Sync {
    /// # Errors
    ///
    /// Fails with [`MusicBrainzBusy`] when no MusicBrainz request slot is free.
    async fn get_artist_information(&self, artist: &Artist) -> laravel::Result<Option<ArtistInformation>>;

    /// # Errors
    ///
    /// Fails with [`MusicBrainzBusy`] when no MusicBrainz request slot is free.
    async fn get_album_information(&self, album: &Album) -> laravel::Result<Option<AlbumInformation>>;
}

/// The `Encyclopedia` binding of `AppServiceProvider`: Last.fm when it's enabled, else
/// MusicBrainz when it's enabled, else `NullEncyclopedia`'s empty entries.
pub struct ConfiguredEncyclopedia;

#[async_trait]
impl Encyclopedia for ConfiguredEncyclopedia {
    async fn get_artist_information(&self, artist: &Artist) -> laravel::Result<Option<ArtistInformation>> {
        if lastfm_service::enabled() {
            Ok(lastfm_service::get_artist_information(artist).await)
        } else if musicbrainz_enabled() {
            musicbrainz::get_artist_information(artist).await
        } else {
            Ok(Some(ArtistInformation::make(None, None, Text::default())))
        }
    }

    async fn get_album_information(&self, album: &Album) -> laravel::Result<Option<AlbumInformation>> {
        if lastfm_service::enabled() {
            Ok(lastfm_service::get_album_information(album).await)
        } else if musicbrainz_enabled() {
            musicbrainz::get_album_information(album).await
        } else {
            Ok(Some(AlbumInformation::make(None, None, Text::default(), Vec::new())))
        }
    }
}

async fn encyclopedia() -> laravel::Result<Inject<dyn Encyclopedia>> {
    laravel::resolve::<dyn Encyclopedia>().await
}

/// The album's entry with its own description and cover shown over the fetched ones. `None`
/// when the album or its artist is unknown and the album has no description. When MusicBrainz
/// is busy, an empty entry, and a job fetches the real one later.
///
/// # Errors
///
/// Fails when the database or cache fails in a way that isn't rescued.
pub async fn get_album_information(album: &mut Album) -> laravel::Result<Option<AlbumInformation>> {
    let info = match Box::pin(get_album_information_or_throw_if_musicbrainz_is_busy(album)).await {
        Err(error) if error.is::<MusicBrainzBusy>() => {
            let mut job = FetchAlbumInformation {
                album: album.clone(),
                unique_lock_owner: String::new(),
            };
            if let Some(owner) = take_unique_lock_if_queueing(&job.unique_id()).await? {
                job.unique_lock_owner = owner;
                laravel::queue::dispatch(job).await?;
            }
            Some(AlbumInformation::make(None, None, Text::default(), Vec::new()))
        }
        result => result?,
    };

    let info = match album
        .description
        .as_deref()
        .filter(|description| php::truthy(description))
    {
        Some(description) => Some(
            info.unwrap_or_else(|| AlbumInformation::make(None, None, Text::default(), Vec::new()))
                .with_description(description),
        ),
        None => info,
    };

    Ok(match image_storage_url(album.cover.as_deref()) {
        Some(cover) => info.map(|info| info.with_cover(cover)),
        None => info,
    })
}

/// The album's entry, without its own description and cover. Stores its MusicBrainz
/// identifiers and year first, and a cover when it has none. `None` when the album or its
/// artist is unknown.
///
/// # Errors
///
/// Fails with [`MusicBrainzBusy`] when no MusicBrainz request slot is free.
pub async fn get_album_information_or_throw_if_musicbrainz_is_busy(
    album: &mut Album,
) -> laravel::Result<Option<AlbumInformation>> {
    let Some(artist) = album.identifiable_artist().await? else {
        return Ok(None);
    };

    // Identifiers come from MusicBrainz whenever it's enabled, even when another service supplies the entry.
    Box::pin(mbid::fetch_and_store_album_mbids(album)).await;
    Box::pin(mbid::fetch_and_store_album_year(album)).await;

    let key = album_information_cache_key(album, &artist);
    Box::pin(remember(&key, || fetch_album_information(album, &artist)))
        .await
        .map(Some)
}

/// The artist's entry with its own description and image shown over the fetched ones. `None`
/// when the artist is Unknown Artist or Various Artists and has no description. When MusicBrainz
/// is busy, an empty entry, and a job fetches the real one later.
///
/// # Errors
///
/// Fails when the database or cache fails in a way that isn't rescued.
pub async fn get_artist_information(artist: &mut Artist) -> laravel::Result<Option<ArtistInformation>> {
    let info = match Box::pin(get_artist_information_or_throw_if_musicbrainz_is_busy(artist)).await {
        Err(error) if error.is::<MusicBrainzBusy>() => {
            let mut job = FetchArtistInformation {
                artist: artist.clone(),
                unique_lock_owner: String::new(),
            };
            if let Some(owner) = take_unique_lock_if_queueing(&job.unique_id()).await? {
                job.unique_lock_owner = owner;
                laravel::queue::dispatch(job).await?;
            }
            Some(ArtistInformation::make(None, None, Text::default()))
        }
        result => result?,
    };

    let info = match artist
        .description
        .as_deref()
        .filter(|description| php::truthy(description))
    {
        Some(description) => Some(
            info.unwrap_or_else(|| ArtistInformation::make(None, None, Text::default()))
                .with_description(description),
        ),
        None => info,
    };

    Ok(match image_storage_url(artist.image.as_deref()) {
        Some(image) => info.map(|info| info.with_image(image)),
        None => info,
    })
}

/// The artist's entry, without its own description and image. Stores its MusicBrainz identifier
/// first, and an image when it has none. `None` for Unknown Artist and Various Artists.
///
/// # Errors
///
/// Fails with [`MusicBrainzBusy`] when no MusicBrainz request slot is free.
pub async fn get_artist_information_or_throw_if_musicbrainz_is_busy(
    artist: &mut Artist,
) -> laravel::Result<Option<ArtistInformation>> {
    if !artist.is_standard() {
        return Ok(None);
    }

    Box::pin(mbid::fetch_and_store_artist_mbid(artist)).await;

    let key = artist_information_cache_key(artist);
    Box::pin(remember(&key, || fetch_artist_information(artist)))
        .await
        .map(Some)
}

/// Drops the album's cached entry.
///
/// # Errors
///
/// Fails when the artist can't be loaded or the cache fails.
pub async fn forget_album_information(album: &Album) -> laravel::Result<()> {
    let artist = match album.artist.try_loaded() {
        Some(artist) => artist.clone(),
        None => album.artist().first().await?,
    };
    let Some(artist) = artist else {
        return Ok(());
    };
    cache::forget(&album_information_cache_key(album, &artist)).await?;

    Ok(())
}

/// Drops the artist's cached entry.
///
/// # Errors
///
/// Fails when the cache fails.
pub async fn forget_artist_information(artist: &Artist) -> laravel::Result<()> {
    cache::forget(&artist_information_cache_key(artist)).await?;

    Ok(())
}

fn album_information_cache_key(album: &Album, artist: &Artist) -> String {
    cache_key(&[&"album information", &album.name(), &artist.name()])
}

fn artist_information_cache_key(artist: &Artist) -> String {
    cache_key(&[&"artist information", &artist.name()])
}

/// The URL of an entry, which only an encyclopedia that knew the album or artist gives.
trait FoundInEncyclopedia {
    fn found_in_encyclopedia(&self) -> bool;
}

impl FoundInEncyclopedia for AlbumInformation {
    fn found_in_encyclopedia(&self) -> bool {
        self.url.is_some()
    }
}

impl FoundInEncyclopedia for ArtistInformation {
    fn found_in_encyclopedia(&self) -> bool {
        self.url.is_some()
    }
}

/// PHP's `Cache::remember` with a week for entries the encyclopedia knew and a day for the
/// others, inside `rescueUnlessMusicBrainzIsBusy`, which fetches without the cache when the cache
/// fails. Unlike PHP, whose fallback fetches again when writing the cache fails after a fetch, the
/// entry is fetched once: a failed write is reported and the fetched entry returned.
async fn remember<T, F>(key: &str, fetch: impl FnOnce() -> F) -> laravel::Result<T>
where
    T: FoundInEncyclopedia + serde::Serialize + serde::de::DeserializeOwned,
    F: Future<Output = laravel::Result<T>>,
{
    match cache::get::<T>(key).await {
        Ok(Some(cached)) => return Ok(cached),
        Ok(None) => {}
        Err(error) => laravel::report(error),
    }

    let info = fetch().await?;
    let ttl: Span = if info.found_in_encyclopedia() {
        1.week()
    } else {
        1.day()
    };
    if let Err(error) = cache::put(key, &info, ttl).await {
        laravel::report(error);
    }

    Ok(info)
}

/// `queueInformationFetchIfPossible`: whether to queue the job, and the owner of the lock that
/// keeps it unique. Nothing is queued when lookups can't be (the `sync` queue) or the same job is
/// still waiting, as PHP's `ShouldBeUnique` does with its lock. The job releases the lock when it
/// ends or fails for good; it expires after an hour should a worker die holding it, where PHP's
/// would last forever.
async fn take_unique_lock_if_queueing(unique_id: &str) -> laravel::Result<Option<String>> {
    if !laravel::resolve::<MusicBrainzRateLimiter>().await?.can_queue_lookups() {
        return Ok(None);
    }

    let lock = cache::lock(&unique_lock_name(unique_id), 1.hours())?;

    Ok(lock.acquire().await?.then(|| lock.owner().to_owned()))
}

/// The name of the cache lock that keeps one information job per album or artist on the queue.
pub(crate) fn unique_lock_name(unique_id: &str) -> String {
    format!("koel_rust_unique_job:{unique_id}")
}

async fn fetch_album_information(album: &mut Album, artist: &Artist) -> laravel::Result<AlbumInformation> {
    let mut info = encyclopedia()
        .await?
        .get_album_information(album)
        .await?
        .unwrap_or_else(|| AlbumInformation::make(None, None, Text::default(), Vec::new()));

    let no_cover_source_available =
        !musicbrainz_enabled() && !spotify::enabled() && !info.cover.as_deref().is_some_and(php::truthy);
    if album.cover.as_deref().is_some_and(php::truthy) || no_cover_source_available {
        return Ok(info);
    }

    match Box::pin(fetch_and_store_album_cover(album, artist, &info)).await {
        Ok(Some(cover)) => info.cover = Some(cover),
        Ok(None) => {}
        Err(error) => laravel::report(error),
    }

    Ok(info)
}

async fn fetch_artist_information(artist: &mut Artist) -> laravel::Result<ArtistInformation> {
    let mut info = encyclopedia()
        .await?
        .get_artist_information(artist)
        .await?
        .unwrap_or_else(|| ArtistInformation::make(None, None, Text::default()));

    let no_image_source_available =
        !musicbrainz_enabled() && !spotify::enabled() && !info.image.as_deref().is_some_and(php::truthy);
    if artist.image.as_deref().is_some_and(php::truthy) || no_image_source_available {
        return Ok(info);
    }

    match Box::pin(fetch_and_store_artist_image(artist, &info)).await {
        Ok(Some(image)) => info.image = Some(image),
        Ok(None) => {}
        Err(error) => laravel::report(error),
    }

    Ok(info)
}

/// The Cover Art Archive's cover, else Spotify's when Spotify is enabled, else the
/// encyclopedia's, stored as the album's cover. Its URL, or `None` when there's none.
async fn fetch_and_store_album_cover(
    album: &mut Album,
    artist: &Artist,
    info: &AlbumInformation,
) -> laravel::Result<Option<String>> {
    let cover_url = match cover_art_archive::try_get_album_cover(album).await? {
        Some(url) => Some(url),
        None if spotify::enabled() => spotify::try_get_album_cover(&album.name(), &artist.name()).await?,
        None => info.cover.clone(),
    };
    let Some(cover_url) = cover_url.filter(|url| php::truthy(url)) else {
        return Ok(None);
    };

    let file_name = album_service::store_album_cover(album, &cover_url).await?;

    Ok(image_storage_url(Some(&file_name)))
}

/// Wikidata's image, else Spotify's when Spotify is enabled, else the encyclopedia's, stored as
/// the artist's image. Its URL, or `None` when there's none.
async fn fetch_and_store_artist_image(
    artist: &mut Artist,
    info: &ArtistInformation,
) -> laravel::Result<Option<String>> {
    let image_url = match wikidata::try_get_artist_image(artist).await? {
        Some(url) => Some(url),
        None if spotify::enabled() => spotify::try_get_artist_image(&artist.name()).await?,
        None => info.image.clone(),
    };
    let Some(image_url) = image_url.filter(|url| php::truthy(url)) else {
        return Ok(None);
    };

    let file_name = laravel::resolve::<ImageStorage>()
        .await?
        .store_image(&image_url, None, None)
        .await?;
    update!(artist {
        image: Some(file_name.clone())
    })
    .await?;

    Ok(image_storage_url(Some(&file_name)))
}
