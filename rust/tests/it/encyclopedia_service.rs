//! Ports of tests/Unit/Services/Integrations/EncyclopediaServiceTest.php,
//! tests/Unit/Jobs/FetchAlbumInformationJobTest.php, FetchArtistInformationJobTest.php,
//! tests/Feature/AlbumInformationTest.php, ArtistInformationTest.php and the information cases
//! of tests/Feature/KoelPlus/PrivateLibraryAccessTest.php.
//!
//! PHP's unit tests mock the encyclopedia, the cover and image sources and the image storage.
//! Here a [`FakeEncyclopedia`] stands in for the encyclopedia, while the Cover Art Archive,
//! Wikidata, Spotify and the image downloads run for real on faked HTTP, and the stored images
//! land on a fake `images` disk.

use std::net::IpAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use app::enums::Edition;
use app::helpers::{TestableIdentifier, Ulid, cache_key, image_storage_url};
use app::jobs::{FetchAlbumInformation, FetchArtistInformation};
use app::models::{Album, Artist, User};
use app::services::integrations::encyclopedia_service::{self, Encyclopedia};
use app::services::integrations::musicbrainz_rate_limiter::{MusicBrainzBusy, MusicBrainzRateLimiter, Sleep};
use app::services::license::LicenseStatus;
use app::services::network::{Lookup, Network, Resolver};
use app::services::token_manager;
use app::testing::http_fixture;
use app::values::{AlbumInformation, ArtistInformation, Text, Track};
use async_trait::async_trait;
use laravel::cache;
use laravel::http::client;
use laravel::model::create;
use laravel::queue;
use laravel::storage;
use laravel::testing::prelude::*;
use serde_json::{Number, json};

/// Answers every lookup with the same entry, or with MusicBrainz being busy, and counts them.
#[derive(Default)]
struct FakeEncyclopedia {
    album: Option<AlbumInformation>,
    artist: Option<ArtistInformation>,
    busy: bool,
    album_lookups: AtomicUsize,
    artist_lookups: AtomicUsize,
}

#[async_trait]
impl Encyclopedia for FakeEncyclopedia {
    async fn get_artist_information(&self, _artist: &Artist) -> laravel::Result<Option<ArtistInformation>> {
        self.artist_lookups.fetch_add(1, Ordering::SeqCst);
        if self.busy {
            return Err(MusicBrainzBusy.into());
        }
        Ok(self.artist.clone())
    }

    async fn get_album_information(&self, _album: &Album) -> laravel::Result<Option<AlbumInformation>> {
        self.album_lookups.fetch_add(1, Ordering::SeqCst);
        if self.busy {
            return Err(MusicBrainzBusy.into());
        }
        Ok(self.album.clone())
    }
}

impl FakeEncyclopedia {
    fn install(self, app: &Application) -> Arc<Self> {
        let fake = Arc::new(self);
        app.swap_as(Arc::clone(&fake) as Arc<dyn Encyclopedia>);
        fake
    }

    fn album_lookups(&self) -> usize {
        self.album_lookups.load(Ordering::SeqCst)
    }

    fn artist_lookups(&self) -> usize {
        self.artist_lookups.load(Ordering::SeqCst)
    }
}

/// Like the PHP tests' `FakeNetwork`: every host resolves to a public address, so images download
/// from the faked HTTP.
struct PublicNetwork;

impl Resolver for PublicNetwork {
    fn lookup<'a>(&'a self, _host: &'a str) -> Lookup<'a> {
        Box::pin(async { Ok(vec!["93.184.215.14".parse::<IpAddr>().unwrap()]) })
    }
}

/// A queue to hand busy lookups to, MusicBrainz requests that never wait, image downloads from
/// faked hosts, and a fake `images` disk.
fn prepare(app: &Application) -> storage::FakeDisk {
    app.swap(MusicBrainzRateLimiter::new("redis").request_interval(Duration::ZERO));
    app.swap(Network::with_resolver(PublicNetwork));
    storage::fake("images").unwrap()
}

/// PHP's unit tests mock the MBID service; without MusicBrainz it stores nothing and sends
/// nothing.
fn without_musicbrainz() -> Application {
    app::testing::configure().with_env("USE_MUSICBRAINZ", "false").create()
}

fn with_spotify() -> Application {
    app::testing::configure()
        .with_envs([
            ("USE_MUSICBRAINZ", "false"),
            ("SPOTIFY_CLIENT_ID", "spotify-client-id"),
            ("SPOTIFY_CLIENT_SECRET", "spotify-client-secret"),
        ])
        .create()
}

fn with_musicbrainz_and_spotify() -> Application {
    app::testing::configure()
        .with_envs([
            ("SPOTIFY_CLIENT_ID", "spotify-client-id"),
            ("SPOTIFY_CLIENT_SECRET", "spotify-client-secret"),
        ])
        .create()
}

/// A cache that can be neither read nor written: Redis on a port nothing listens on.
fn with_a_broken_cache() -> Application {
    app::testing::configure()
        .with_envs([
            ("USE_MUSICBRAINZ", "false"),
            ("CACHE_DRIVER", "redis"),
            ("REDIS_HOST", "127.0.0.1"),
            ("REDIS_PORT", "1"),
        ])
        .create()
}

fn png() -> Vec<u8> {
    std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/cover.png")).unwrap()
}

fn image(url_pattern: &str) -> (String, client::FakeResponse) {
    (url_pattern.to_owned(), client::response().body(png()))
}

fn album_info(cover: Option<&str>) -> AlbumInformation {
    AlbumInformation::make(None, cover.map(str::to_owned), Text::default(), Vec::new())
}

fn artist_info(image: Option<&str>) -> ArtistInformation {
    ArtistInformation::make(None, image.map(str::to_owned), Text::default())
}

async fn album_without_cover() -> laravel::Result<Album> {
    create!(Album::factory() { cover: "" }).await
}

async fn artist_without_image(mbid: Option<&str>) -> laravel::Result<Artist> {
    create!(Artist::factory() { image: "", mbid: mbid }).await
}

// EncyclopediaServiceTest

#[laravel::test(app = without_musicbrainz)]
async fn get_album_information(app: Application) -> laravel::Result<()> {
    prepare(&app);
    FakeEncyclopedia {
        album: Some(album_info(None)),
        ..Default::default()
    }
    .install(&app);
    let mut album = Album::factory().create().await?;

    let info = encyclopedia_service::get_album_information(&mut album).await?;

    assert_eq!(info, Some(album_info(image_storage_url(album.cover.as_deref()).as_deref())));
    let artist = album.artist().first().await?.unwrap();
    let key = cache_key(&[&"album information", &album.name(), &artist.name()]);
    assert!(cache::get::<AlbumInformation>(&key).await?.is_some());
    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn get_album_information_keeps_the_albums_own_cover(app: Application) -> laravel::Result<()> {
    prepare(&app);
    FakeEncyclopedia {
        album: Some(album_info(Some("https://wiki.example.com/album-cover.jpg"))),
        ..Default::default()
    }
    .install(&app);
    let mut album = create!(Album::factory() { cover: "own-cover.jpg" }).await?;

    let info = encyclopedia_service::get_album_information(&mut album).await?.unwrap();

    assert_eq!(info.cover, image_storage_url(Some("own-cover.jpg")));
    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn get_album_information_tries_downloading_cover(app: Application) -> laravel::Result<()> {
    let disk = prepare(&app);
    let ulid = Ulid::freeze(None);
    let (pattern, cover) = image("https://wiki.example.com/album-cover.jpg");
    let http = client::fake().with(&pattern, cover).prevent_stray_requests();
    FakeEncyclopedia {
        album: Some(album_info(Some("https://wiki.example.com/album-cover.jpg"))),
        ..Default::default()
    }
    .install(&app);
    let mut album = album_without_cover().await?;

    let info = encyclopedia_service::get_album_information(&mut album).await?.unwrap();

    let file_name = format!("{ulid}.avif");
    http.assert_sent(|request| request.url() == "https://wiki.example.com/album-cover.jpg");
    assert!(disk.exists(&file_name).await?);
    assert_eq!(album.cover.as_deref(), Some(file_name.as_str()));
    assert_eq!(Album::find_or_fail(album.id.clone()).await?.cover.as_deref(), Some(file_name.as_str()));
    assert_eq!(info.cover, image_storage_url(Some(&file_name)));
    Ok(())
}

#[laravel::test(app = with_spotify)]
async fn get_album_information_prefers_spotify_for_fetching_cover_image(app: Application) -> laravel::Result<()> {
    prepare(&app);
    let (pattern, cover) = image("https://spotify.com/cover.jpg");
    let http = client::fake()
        .with(
            "accounts.spotify.com/api/token",
            json!({ "access_token": "token", "token_type": "Bearer", "expires_in": 3600 }),
        )
        .with(
            "api.spotify.com/v1/search*",
            json!({ "albums": { "items": [{ "images": [{ "url": "https://spotify.com/cover.jpg" }] }] } }),
        )
        .with(&pattern, cover)
        .prevent_stray_requests();
    FakeEncyclopedia {
        album: Some(album_info(Some("https://wiki.example.com/album-cover.jpg"))),
        ..Default::default()
    }
    .install(&app);
    let mut album = album_without_cover().await?;

    encyclopedia_service::get_album_information(&mut album).await?;

    http.assert_sent(|request| request.url() == "https://spotify.com/cover.jpg");
    http.assert_not_sent(|request| request.url().contains("wiki.example.com"));
    assert!(album.cover.is_some_and(|cover| !cover.is_empty()));
    Ok(())
}

const RELEASE_MBID: &str = "c771f7fc-9e62-4349-a2e3-ceaf7122bf5b";
const ARCHIVE_COVER: &str =
    "https://coverartarchive.org/release/c771f7fc-9e62-4349-a2e3-ceaf7122bf5b/30501372565-1200.jpg";

#[laravel::test(app = with_musicbrainz_and_spotify)]
async fn get_album_information_prefers_the_cover_art_archive_over_spotify(app: Application) -> laravel::Result<()> {
    prepare(&app);
    let (pattern, cover) = image(ARCHIVE_COVER);
    let http = client::fake()
        .with(&pattern, cover)
        .with(
            &format!("coverartarchive.org/release/{RELEASE_MBID}"),
            http_fixture("cover-art-archive/front-cover.json"),
        )
        // The release's tracks and year, which the MBID service asks for first.
        .with("musicbrainz.org/*", json!({}))
        .prevent_stray_requests();
    FakeEncyclopedia {
        album: Some(album_info(Some("https://wiki.example.com/album-cover.jpg"))),
        ..Default::default()
    }
    .install(&app);
    let mut album = create!(Album::factory() { cover: "", mbid: RELEASE_MBID }).await?;

    encyclopedia_service::get_album_information(&mut album).await?;

    http.assert_sent(|request| request.url() == ARCHIVE_COVER);
    http.assert_not_sent(|request| request.url().contains("spotify"));
    assert!(album.cover.is_some_and(|cover| !cover.is_empty()));
    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn get_artist_information(app: Application) -> laravel::Result<()> {
    prepare(&app);
    FakeEncyclopedia {
        artist: Some(artist_info(None)),
        ..Default::default()
    }
    .install(&app);
    let mut artist = Artist::factory().create().await?;
    assert!(artist.image.as_deref().is_some_and(|image| !image.is_empty()));

    let info = encyclopedia_service::get_artist_information(&mut artist).await?;

    assert_eq!(info, Some(artist_info(image_storage_url(artist.image.as_deref()).as_deref())));
    let key = cache_key(&[&"artist information", &artist.name()]);
    assert!(cache::get::<ArtistInformation>(&key).await?.is_some());
    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn get_artist_information_keeps_the_artists_own_image(app: Application) -> laravel::Result<()> {
    prepare(&app);
    FakeEncyclopedia {
        artist: Some(artist_info(Some("https://wiki.example.com/artist-image.jpg"))),
        ..Default::default()
    }
    .install(&app);
    let mut artist = create!(Artist::factory() { image: "own-image.jpg" }).await?;

    let info = encyclopedia_service::get_artist_information(&mut artist).await?.unwrap();

    assert_eq!(info.image, image_storage_url(Some("own-image.jpg")));
    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn get_artist_information_tries_downloading_image(app: Application) -> laravel::Result<()> {
    let disk = prepare(&app);
    let ulid = Ulid::freeze(None);
    let (pattern, picture) = image("https://wiki.example.com/artist-image.jpg");
    let http = client::fake().with(&pattern, picture).prevent_stray_requests();
    FakeEncyclopedia {
        artist: Some(artist_info(Some("https://wiki.example.com/artist-image.jpg"))),
        ..Default::default()
    }
    .install(&app);
    let mut artist = artist_without_image(None).await?;

    let info = encyclopedia_service::get_artist_information(&mut artist).await?.unwrap();

    let file_name = format!("{ulid}.avif");
    http.assert_sent(|request| request.url() == "https://wiki.example.com/artist-image.jpg");
    assert!(disk.exists(&file_name).await?);
    assert_eq!(Artist::find_or_fail(artist.id.clone()).await?.image.as_deref(), Some(file_name.as_str()));
    assert_eq!(info.image, image_storage_url(Some(&file_name)));
    Ok(())
}

#[laravel::test(app = with_spotify)]
async fn get_artist_information_prefers_spotify_for_fetching_image(app: Application) -> laravel::Result<()> {
    prepare(&app);
    let (pattern, picture) = image("https://spotify.com/image.jpg");
    let http = client::fake()
        .with(
            "accounts.spotify.com/api/token",
            json!({ "access_token": "token", "token_type": "Bearer", "expires_in": 3600 }),
        )
        .with(
            "api.spotify.com/v1/search*",
            json!({ "artists": { "items": [{ "images": [{ "url": "https://spotify.com/image.jpg" }] }] } }),
        )
        .with(&pattern, picture)
        .prevent_stray_requests();
    FakeEncyclopedia {
        artist: Some(artist_info(Some("https://wiki.example.com/artist-image.jpg"))),
        ..Default::default()
    }
    .install(&app);
    let mut artist = artist_without_image(None).await?;

    encyclopedia_service::get_artist_information(&mut artist).await?;

    http.assert_sent(|request| request.url() == "https://spotify.com/image.jpg");
    http.assert_not_sent(|request| request.url().contains("wiki.example.com"));
    assert!(artist.image.is_some_and(|image| !image.is_empty()));
    Ok(())
}

#[laravel::test(app = with_a_broken_cache)]
async fn get_album_information_gracefully_handles_cache_failure(app: Application) -> laravel::Result<()> {
    prepare(&app);
    let encyclopedia = FakeEncyclopedia {
        album: Some(album_info(None)),
        ..Default::default()
    }
    .install(&app);
    let mut album = Album::factory().create().await?;

    let info = encyclopedia_service::get_album_information(&mut album).await?;

    assert_eq!(info, Some(album_info(image_storage_url(album.cover.as_deref()).as_deref())));
    // Fetched once, though neither the read nor the write of the cache worked.
    assert_eq!(encyclopedia.album_lookups(), 1);
    Ok(())
}

#[laravel::test(app = with_a_broken_cache)]
async fn get_artist_information_gracefully_handles_cache_failure(app: Application) -> laravel::Result<()> {
    prepare(&app);
    let encyclopedia = FakeEncyclopedia {
        artist: Some(artist_info(None)),
        ..Default::default()
    }
    .install(&app);
    let mut artist = create!(Artist::factory() { image: "existing.jpg" }).await?;

    let info = encyclopedia_service::get_artist_information(&mut artist).await?;

    assert_eq!(info, Some(artist_info(image_storage_url(Some("existing.jpg")).as_deref())));
    assert_eq!(encyclopedia.artist_lookups(), 1);
    Ok(())
}

const ARTIST_MBID: &str = "6da0515e-a27d-449d-84cc-00713c38a140";
const WIKIDATA_IMAGE: &str =
    "https://commons.wikimedia.org/wiki/Special:FilePath/Skid%20Row%20live%201991.jpg?width=640";

/// MusicBrainz's link from the artist to its Wikidata entity, whose image is on Wikimedia Commons.
fn wikidata_image() -> client::HttpFake {
    let (pattern, picture) = image(WIKIDATA_IMAGE);
    client::fake()
        .with(&pattern, picture)
        .with("musicbrainz.org/*", http_fixture("musicbrainz/artist-rel-urls.json"))
        .with("www.wikidata.org/*", http_fixture("wikidata/entity-with-image.json"))
}

#[laravel::test]
async fn get_artist_information_fetches_the_wikidata_image_whatever_the_encyclopedia(
    app: Application,
) -> laravel::Result<()> {
    prepare(&app);
    let http = wikidata_image().prevent_stray_requests();
    FakeEncyclopedia {
        artist: Some(artist_info(None)),
        ..Default::default()
    }
    .install(&app);
    let mut artist = artist_without_image(Some(ARTIST_MBID)).await?;

    encyclopedia_service::get_artist_information(&mut artist).await?;

    http.assert_sent(|request| request.url() == WIKIDATA_IMAGE);
    assert!(artist.image.is_some_and(|image| !image.is_empty()));
    Ok(())
}

#[laravel::test(app = with_musicbrainz_and_spotify)]
async fn get_artist_information_prefers_the_wikidata_image_over_spotify(app: Application) -> laravel::Result<()> {
    prepare(&app);
    let http = wikidata_image().prevent_stray_requests();
    FakeEncyclopedia {
        artist: Some(artist_info(None)),
        ..Default::default()
    }
    .install(&app);
    let mut artist = artist_without_image(Some(ARTIST_MBID)).await?;

    encyclopedia_service::get_artist_information(&mut artist).await?;

    http.assert_sent(|request| request.url() == WIKIDATA_IMAGE);
    http.assert_not_sent(|request| request.url().contains("spotify"));
    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn retry_an_album_not_found_in_the_encyclopedia_the_next_day(app: Application) -> laravel::Result<()> {
    prepare(&app);
    app.freeze_time();
    let encyclopedia = FakeEncyclopedia::default().install(&app);
    let mut album = create!(Album::factory() { cover: "existing.jpg" }).await?;

    encyclopedia_service::get_album_information(&mut album).await?;
    app.travel(23.hours());
    encyclopedia_service::get_album_information(&mut album).await?;
    assert_eq!(encyclopedia.album_lookups(), 1);
    app.travel(2.hours());
    encyclopedia_service::get_album_information(&mut album).await?;

    assert_eq!(encyclopedia.album_lookups(), 2);
    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn keep_an_album_found_in_the_encyclopedia_for_a_week(app: Application) -> laravel::Result<()> {
    prepare(&app);
    app.freeze_time();
    let encyclopedia = FakeEncyclopedia {
        album: Some(AlbumInformation::make(
            Some("https://www.last.fm/music/Cher/Believe".to_owned()),
            None,
            Text::default(),
            Vec::new(),
        )),
        ..Default::default()
    }
    .install(&app);
    let mut album = create!(Album::factory() { cover: "existing.jpg" }).await?;

    encyclopedia_service::get_album_information(&mut album).await?;
    app.travel(6.days());
    encyclopedia_service::get_album_information(&mut album).await?;
    assert_eq!(encyclopedia.album_lookups(), 1);
    app.travel(2.days());
    encyclopedia_service::get_album_information(&mut album).await?;

    assert_eq!(encyclopedia.album_lookups(), 2);
    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn forget_cached_album_information(app: Application) -> laravel::Result<()> {
    prepare(&app);
    let encyclopedia = FakeEncyclopedia {
        album: Some(album_info(None)),
        ..Default::default()
    }
    .install(&app);
    let mut album = create!(Album::factory() { cover: "existing.jpg" }).await?;

    encyclopedia_service::get_album_information(&mut album).await?;
    encyclopedia_service::get_album_information(&mut album).await?;
    assert_eq!(encyclopedia.album_lookups(), 1);
    encyclopedia_service::forget_album_information(&album).await?;
    encyclopedia_service::get_album_information(&mut album).await?;

    assert_eq!(encyclopedia.album_lookups(), 2);
    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn forget_cached_artist_information(app: Application) -> laravel::Result<()> {
    prepare(&app);
    let encyclopedia = FakeEncyclopedia {
        artist: Some(artist_info(None)),
        ..Default::default()
    }
    .install(&app);
    let mut artist = create!(Artist::factory() { image: "existing.jpg" }).await?;

    encyclopedia_service::get_artist_information(&mut artist).await?;
    encyclopedia_service::get_artist_information(&mut artist).await?;
    assert_eq!(encyclopedia.artist_lookups(), 1);
    encyclopedia_service::forget_artist_information(&artist).await?;
    encyclopedia_service::get_artist_information(&mut artist).await?;

    assert_eq!(encyclopedia.artist_lookups(), 2);
    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn leave_a_busy_album_lookup_uncached_and_fill_it_in_later(app: Application) -> laravel::Result<()> {
    prepare(&app);
    let queue = queue::fake();
    let encyclopedia = FakeEncyclopedia {
        busy: true,
        ..Default::default()
    }
    .install(&app);
    let mut album = Album::factory().create().await?;

    assert_eq!(
        encyclopedia_service::get_album_information(&mut album).await?,
        Some(album_info(image_storage_url(album.cover.as_deref()).as_deref())),
    );
    encyclopedia_service::get_album_information(&mut album).await?;

    assert_eq!(encyclopedia.album_lookups(), 2);
    // One job per album waits on the queue, as with PHP's `ShouldBeUnique`.
    queue.assert_pushed_times::<FetchAlbumInformation>(1);
    let id = album.id.clone();
    queue.assert_pushed_where::<FetchAlbumInformation>(move |job| job.album.id == id);
    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn leave_a_busy_artist_lookup_uncached_and_fill_it_in_later(app: Application) -> laravel::Result<()> {
    prepare(&app);
    let queue = queue::fake();
    let encyclopedia = FakeEncyclopedia {
        busy: true,
        ..Default::default()
    }
    .install(&app);
    let mut artist = Artist::factory().create().await?;

    assert_eq!(
        encyclopedia_service::get_artist_information(&mut artist).await?,
        Some(artist_info(image_storage_url(artist.image.as_deref()).as_deref())),
    );
    encyclopedia_service::get_artist_information(&mut artist).await?;

    assert_eq!(encyclopedia.artist_lookups(), 2);
    queue.assert_pushed_times::<FetchArtistInformation>(1);
    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn queue_nothing_for_a_busy_lookup_without_a_queue(app: Application) -> laravel::Result<()> {
    prepare(&app);
    app.swap(MusicBrainzRateLimiter::new("sync"));
    FakeEncyclopedia {
        busy: true,
        ..Default::default()
    }
    .install(&app);
    let mut album = Album::factory().create().await?;
    let queue = queue::fake();

    encyclopedia_service::get_album_information(&mut album).await?;

    queue.assert_nothing_pushed();
    Ok(())
}

// The encyclopedia choice (AppServiceProvider): Last.fm, else MusicBrainz, else nothing.

fn with_lastfm() -> Application {
    app::testing::configure()
        .with_envs([("LASTFM_API_KEY", "key"), ("LASTFM_API_SECRET", "secret")])
        .create()
}

#[laravel::test(app = with_lastfm)]
async fn use_lastfm_when_it_is_enabled(app: Application) -> laravel::Result<()> {
    prepare(&app);
    let http = client::fake()
        .with("ws.audioscrobbler.com/*", http_fixture("lastfm/artist.json"))
        // MBIDs are still stored from MusicBrainz, which knows nothing here.
        .with("musicbrainz.org/*", json!({}))
        .prevent_stray_requests();
    let mut artist = create!(Artist::factory() { raw_name: "Kamelot", image: "existing.jpg" }).await?;

    let info = encyclopedia_service::get_artist_information(&mut artist).await?.unwrap();

    assert_eq!(info.url.as_deref(), Some("https://www.last.fm/music/Kamelot"));
    assert_eq!(
        http.sent()
            .iter()
            .filter(|request| request.url().contains("audioscrobbler"))
            .count(),
        1
    );
    http.assert_sent(|request| request.url().contains("musicbrainz.org/ws/2/artist"));
    Ok(())
}

#[laravel::test]
async fn use_musicbrainz_without_lastfm(app: Application) -> laravel::Result<()> {
    prepare(&app);
    let _http = client::fake()
        .with("musicbrainz.org/ws/2/artist?*", http_fixture("musicbrainz/artist-search.json"))
        .with("musicbrainz.org/ws/2/artist/*", http_fixture("musicbrainz/artist-rel-urls.json"))
        .with("www.wikidata.org/*", http_fixture("wikidata/entity.json"))
        .with("en.wikipedia.org/*", http_fixture("wikipedia/artist-page-summary.json"))
        .prevent_stray_requests();
    let mut artist = create!(Artist::factory() { raw_name: "Skid Row", image: "existing.jpg" }).await?;

    let info = encyclopedia_service::get_artist_information(&mut artist).await?.unwrap();

    assert_eq!(
        info.url.as_deref(),
        Some("https://en.wikipedia.org/wiki/Skid_Row_(American_band)")
    );
    // The MBID was stored before the lookup.
    assert!(Artist::find_or_fail(artist.id.clone()).await?.mbid.is_some());
    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn use_nothing_without_lastfm_or_musicbrainz(app: Application) -> laravel::Result<()> {
    prepare(&app);
    let http = client::fake().prevent_stray_requests();
    let mut album = create!(Album::factory() { cover: "" }).await?;

    let info = encyclopedia_service::get_album_information(&mut album).await?;

    assert_eq!(info, Some(album_info(None)));
    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn give_nothing_for_an_unknown_album_or_artist(app: Application) -> laravel::Result<()> {
    prepare(&app);
    let encyclopedia = FakeEncyclopedia::default().install(&app);
    let mut unknown_artist = create!(Artist::factory() { raw_name: "Unknown Artist" }).await?;
    let mut various = create!(Artist::factory() { raw_name: "Various Artists" }).await?;
    let mut unknown_album = create!(Album::factory() { raw_name: "Unknown Album" }).await?;
    let mut by_unknown_artist = create!(Album::factory() { artist: &unknown_artist }).await?;

    assert_eq!(encyclopedia_service::get_artist_information(&mut unknown_artist).await?, None);
    assert_eq!(encyclopedia_service::get_artist_information(&mut various).await?, None);
    assert_eq!(encyclopedia_service::get_album_information(&mut unknown_album).await?, None);
    assert_eq!(encyclopedia_service::get_album_information(&mut by_unknown_artist).await?, None);
    assert_eq!(encyclopedia.album_lookups() + encyclopedia.artist_lookups(), 0);

    // With a description, there is something to show.
    let mut described = create!(Album::factory() { raw_name: "Unknown Album", description: "<p>Mine</p>" }).await?;
    let info = encyclopedia_service::get_album_information(&mut described).await?.unwrap();
    assert_eq!(info.wiki, Text::both("<p>Mine</p>"));
    assert_eq!(info.cover, image_storage_url(described.cover.as_deref()));
    Ok(())
}

// FetchAlbumInformationJobTest and FetchArtistInformationJobTest

/// A limiter for a worker on the database queue whose next slot is `wait` away, and whose waits
/// move the application's clock.
fn limiter_with_next_slot_in(app: &Application, wait: Duration) -> MusicBrainzRateLimiter {
    app.freeze_time();
    let clock = app.clone();
    let sleep: Sleep = Arc::new(move |duration| {
        clock.travel(duration);
        Box::pin(async {})
    });

    MusicBrainzRateLimiter::new("database")
        .request_interval(wait)
        .sleep_with(sleep)
}

/// MusicBrainz knowing no Wikidata entity for the artist, which the real encyclopedia asks it
/// for (with a slot) since the artist has an MBID.
fn musicbrainz_without_wikidata() -> client::HttpFake {
    client::fake()
        .with("musicbrainz.org/*", json!({ "relations": [] }))
        .prevent_stray_requests()
}

#[laravel::test]
async fn wait_for_a_musicbrainz_slot_while_fetching(app: Application) -> laravel::Result<()> {
    let http = musicbrainz_without_wikidata();
    let limiter = limiter_with_next_slot_in(&app, Duration::from_secs(29));
    // Someone just took a slot: the next one is 29 seconds away, within the job's 30.
    limiter.take_request_slot().await?;
    app.swap(limiter);
    let artist = create!(Artist::factory() { image: "existing.jpg", mbid: ARTIST_MBID }).await?;

    app.job(FetchArtistInformation {
        artist,
        unique_lock_owner: "owner".to_owned(),
    })
    .await
    .assert_succeeded();

    http.assert_sent_count(1);
    Ok(())
}

#[laravel::test]
async fn try_again_later_when_no_slot_frees_up(app: Application) -> laravel::Result<()> {
    let http = musicbrainz_without_wikidata();
    let limiter = limiter_with_next_slot_in(&app, Duration::from_secs(31));
    limiter.take_request_slot().await?;
    app.swap(limiter);
    let artist = create!(Artist::factory() { image: "existing.jpg", mbid: ARTIST_MBID }).await?;

    app.job(FetchArtistInformation {
        artist,
        unique_lock_owner: "owner".to_owned(),
    })
    .await
    .assert_released_after(60.seconds());

    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn fetch_the_album_information_in_a_job(app: Application) -> laravel::Result<()> {
    prepare(&app);
    let encyclopedia = FakeEncyclopedia {
        busy: true,
        ..Default::default()
    }
    .install(&app);
    let queue = queue::fake();
    let mut album = Album::factory().create().await?;
    encyclopedia_service::get_album_information(&mut album).await?;
    let owner = std::cell::RefCell::new(String::new());
    queue.assert_pushed_where::<FetchAlbumInformation>(|job| {
        owner.replace(job.unique_lock_owner.clone());
        true
    });
    let owner = owner.into_inner();
    drop(queue);

    // The job runs the busy lookup again and is released.
    app.job(FetchAlbumInformation {
        album: album.clone(),
        unique_lock_owner: owner.clone(),
    })
    .await
    .assert_released_after(60.seconds());
    assert_eq!(encyclopedia.album_lookups(), 2);
    assert!(
        !cache::lock(&format!("koel_rust_unique_job:fetch-album-information:{}", album.id), 1.hours())?
            .acquire()
            .await?,
        "a released job keeps its lock"
    );

    // Once MusicBrainz answers, the job fills the cache and gives the lock back.
    let encyclopedia = FakeEncyclopedia {
        album: Some(AlbumInformation::make(
            Some("https://example.com/album".to_owned()),
            None,
            Text::default(),
            vec![Track {
                title: Some("One".to_owned()),
                length: Number::from(61),
                url: None,
            }],
        )),
        ..Default::default()
    }
    .install(&app);
    app.job(FetchAlbumInformation {
        album: album.clone(),
        unique_lock_owner: owner,
    })
    .await
    .assert_succeeded();
    assert_eq!(encyclopedia.album_lookups(), 1);

    let info = encyclopedia_service::get_album_information(&mut album).await?.unwrap();
    assert_eq!(info.url.as_deref(), Some("https://example.com/album"));
    assert_eq!(encyclopedia.album_lookups(), 1);
    assert!(
        cache::lock(&format!("koel_rust_unique_job:fetch-album-information:{}", album.id), 1.hours())?
            .acquire()
            .await?
    );
    Ok(())
}

#[laravel::test]
async fn run_once_at_a_time_per_album_or_artist(_app: Application) -> laravel::Result<()> {
    let album = Album::factory().create().await?;
    let artist = Artist::factory().create().await?;

    let album_job = FetchAlbumInformation {
        album: album.clone(),
        unique_lock_owner: String::new(),
    };
    let artist_job = FetchArtistInformation {
        artist: artist.clone(),
        unique_lock_owner: String::new(),
    };

    assert_eq!(album_job.unique_id(), format!("fetch-album-information:{}", album.id));
    assert_eq!(artist_job.unique_id(), format!("fetch-artist-information:{}", artist.id));
    Ok(())
}

// AlbumInformationTest, ArtistInformationTest and KoelPlus/PrivateLibraryAccessTest

async fn token(user: &User) -> laravel::Result<String> {
    Ok(token_manager::create_token(user, &["*"]).await?.plain_text_token)
}

fn without_lastfm_or_musicbrainz() -> Application {
    without_musicbrainz()
}

#[laravel::test(app = without_musicbrainz)]
async fn get_album_information_over_http(app: Application) -> laravel::Result<()> {
    prepare(&app);
    FakeEncyclopedia {
        album: Some(AlbumInformation::make(
            Some("https://lastfm.com/album/foo".to_owned()),
            Some("https://lastfm.com/cover/foo".to_owned()),
            Text::new("foo", "bar"),
            vec![
                Track {
                    title: Some("foo".to_owned()),
                    length: Number::from(123),
                    url: Some("https://lastfm.com/track/foo".to_owned()),
                },
                Track {
                    title: Some("bar".to_owned()),
                    length: Number::from(456),
                    url: Some("https://lastfm.com/track/bar".to_owned()),
                },
            ],
        )),
        ..Default::default()
    }
    .install(&app);
    let album = create!(Album::factory() { cover: "" }).await?;
    let user = User::factory().create().await?;

    app.get(format!("/api/albums/{}/information", album.id))
        .token(token(&user).await?)
        .await
        .assert_ok()
        .assert_exact_json(json!({
            "url": "https://lastfm.com/album/foo",
            "cover": "https://lastfm.com/cover/foo",
            "wiki": { "summary": "foo", "full": "bar" },
            "tracks": [
                { "title": "foo", "length": 123, "url": "https://lastfm.com/track/foo" },
                { "title": "bar", "length": 456, "url": "https://lastfm.com/track/bar" },
            ],
        }));
    Ok(())
}

#[laravel::test(app = without_lastfm_or_musicbrainz)]
async fn get_album_information_without_lastfm_still_returns_valid_structure(app: Application) -> laravel::Result<()> {
    let album = Album::factory().create().await?;
    let user = User::factory().create().await?;

    app.get(format!("/api/albums/{}/information", album.id))
        .token(token(&user).await?)
        .await
        .assert_ok()
        .assert_exact_json(json!({
            "url": null,
            "cover": image_storage_url(album.cover.as_deref()),
            "wiki": { "summary": "", "full": "" },
            "tracks": [],
        }));
    Ok(())
}

#[laravel::test(app = without_lastfm_or_musicbrainz)]
async fn show_the_users_album_description_instead_of_the_fetched_one(app: Application) -> laravel::Result<()> {
    let album = create!(Album::factory() { description: "<p>My own words</p>" }).await?;
    let user = User::factory().create().await?;

    app.get(format!("/api/albums/{}/information", album.id))
        .token(token(&user).await?)
        .await
        .assert_ok()
        .assert_json_path("wiki.summary", "<p>My own words</p>")
        .assert_json_path("wiki.full", "<p>My own words</p>");
    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn get_artist_information_over_http(app: Application) -> laravel::Result<()> {
    prepare(&app);
    FakeEncyclopedia {
        artist: Some(ArtistInformation::make(
            Some("https://lastfm.com/artist/foo".to_owned()),
            Some("https://lastfm.com/image/foo".to_owned()),
            Text::new("foo", "bar"),
        )),
        ..Default::default()
    }
    .install(&app);
    let artist = create!(Artist::factory() { image: "" }).await?;
    let user = User::factory().create().await?;

    app.get(format!("/api/artists/{}/information", artist.id))
        .token(token(&user).await?)
        .await
        .assert_ok()
        .assert_exact_json(json!({
            "url": "https://lastfm.com/artist/foo",
            "image": "https://lastfm.com/image/foo",
            "bio": { "summary": "foo", "full": "bar" },
        }));
    Ok(())
}

#[laravel::test(app = without_lastfm_or_musicbrainz)]
async fn get_artist_information_without_lastfm_still_returns_valid_structure(app: Application) -> laravel::Result<()> {
    let artist = Artist::factory().create().await?;
    let user = User::factory().create().await?;

    app.get(format!("/api/artists/{}/information", artist.id))
        .token(token(&user).await?)
        .await
        .assert_ok()
        .assert_exact_json(json!({
            "url": null,
            "image": image_storage_url(artist.image.as_deref()),
            "bio": { "summary": "", "full": "" },
        }));
    Ok(())
}

#[laravel::test(app = without_lastfm_or_musicbrainz)]
async fn show_the_users_artist_description_instead_of_the_fetched_one(app: Application) -> laravel::Result<()> {
    let artist = create!(Artist::factory() { description: "<p>My own words</p>" }).await?;
    let user = User::factory().create().await?;

    app.get(format!("/api/artists/{}/information", artist.id))
        .token(token(&user).await?)
        .await
        .assert_ok()
        .assert_json_path("bio.summary", "<p>My own words</p>")
        .assert_json_path("bio.full", "<p>My own words</p>");
    Ok(())
}

#[laravel::test(app = without_lastfm_or_musicbrainz)]
async fn answer_an_empty_object_for_an_unknown_artist(app: Application) -> laravel::Result<()> {
    let artist = create!(Artist::factory() { raw_name: "Unknown Artist" }).await?;
    let user = User::factory().create().await?;

    app.get(format!("/api/artists/{}/information", artist.id))
        .token(token(&user).await?)
        .await
        .assert_ok()
        .assert_exact_json(json!({}));
    Ok(())
}

#[laravel::test(app = without_lastfm_or_musicbrainz)]
async fn refuse_someone_elses_album_and_artist_with_plus(app: Application) -> laravel::Result<()> {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
    let album = Album::factory().create().await?;
    let artist = Artist::factory().create().await?;
    let stranger = User::factory().create().await?;
    let token = token(&stranger).await?;

    app.get(format!("/api/albums/{}/information", album.id))
        .token(token.clone())
        .await
        .assert_forbidden();
    app.get(format!("/api/artists/{}/information", artist.id))
        .token(token)
        .await
        .assert_forbidden();
    Ok(())
}

#[laravel::test(app = without_lastfm_or_musicbrainz)]
async fn answer_404_for_an_unknown_album_or_artist(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let token = token(&user).await?;

    app.get("/api/albums/01JUNKNOWNALBUM000000000000/information")
        .token(token.clone())
        .header("accept", "application/json")
        .await
        .assert_not_found();
    app.get("/api/artists/01JUNKNOWNARTIST00000000000/information")
        .token(token)
        .header("accept", "application/json")
        .await
        .assert_not_found();
    Ok(())
}
