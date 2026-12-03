//! Ports of tests/Feature/Commands/FetchArtworkCommandTest.php.
//!
//! PHP mocks `EncyclopediaService`; here a [`FakeEncyclopedia`] stands in for the encyclopedia
//! while the Spotify lookups and image downloads it triggers run on faked HTTP, and the stored
//! images land on a fake `images` disk.

use std::net::IpAddr;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use app::models::{Album, Artist};
use app::services::integrations::encyclopedia_service::Encyclopedia;
use app::services::network::{Lookup, Network, Resolver};
use app::values::{AlbumInformation, ArtistInformation, Text};
use async_trait::async_trait;
use laravel::http::client;
use laravel::model::create;
use laravel::storage;
use laravel::testing::prelude::*;
use serde_json::json;

/// Answers every lookup with the same entry and counts them.
#[derive(Default)]
struct FakeEncyclopedia {
    album: Option<AlbumInformation>,
    artist: Option<ArtistInformation>,
    album_lookups: AtomicUsize,
    artist_lookups: AtomicUsize,
}

#[async_trait]
impl Encyclopedia for FakeEncyclopedia {
    async fn get_artist_information(&self, _artist: &Artist) -> laravel::Result<Option<ArtistInformation>> {
        self.artist_lookups.fetch_add(1, Ordering::SeqCst);
        Ok(self.artist.clone())
    }

    async fn get_album_information(&self, _album: &Album) -> laravel::Result<Option<AlbumInformation>> {
        self.album_lookups.fetch_add(1, Ordering::SeqCst);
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

/// A fake `images` disk for the covers and images the command stores.
fn prepare(app: &Application) -> storage::FakeDisk {
    app.swap(Network::with_resolver(PublicNetwork));
    storage::fake("images").unwrap()
}

fn without_services() -> Application {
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

fn png() -> Vec<u8> {
    std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/cover.png")).unwrap()
}

/// `php artisan <args>` in the legacy worktree with `env`, as (exit code, stdout, stderr), or
/// `None` without PHP.
fn artisan(args: &[&str], env: &[(&str, &str)]) -> Option<(i32, String, String)> {
    let checkout = app::testing::legacy_php()?;
    let output = Command::new("php")
        .arg("artisan")
        .args(args)
        .envs(env.iter().copied())
        .current_dir(checkout)
        .output()
        .expect("php runs");

    Some((
        output.status.code().unwrap_or(-1),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    ))
}

/// Spotify finds an image for every artist and album, and serves it.
fn spotify_http() -> client::HttpFake {
    let (pattern, picture) = (
        "https://spotify.com/image.jpg".to_owned(),
        client::response().body(png()),
    );

    client::fake()
        .with(
            "accounts.spotify.com/api/token",
            json!({ "access_token": "token", "token_type": "Bearer", "expires_in": 3600 }),
        )
        .with(
            "api.spotify.com/v1/search*",
            json!({
                "artists": { "items": [{ "images": [{ "url": "https://spotify.com/image.jpg" }] }] },
                "albums": { "items": [{ "images": [{ "url": "https://spotify.com/image.jpg" }] }] },
            }),
        )
        .with(&pattern, picture)
}

#[laravel::test(app = without_services)]
async fn fail_when_no_service_is_configured(app: Application) {
    let result = app.command("koel:fetch-artwork").await;

    result
        .assert_failed()
        .assert_output_contains("Please configure Spotify and/or MusicBrainz integration first.");

    // The same bytes as `php artisan koel:fetch-artwork`, which touches no database on this path.
    let env = [("USE_MUSICBRAINZ", "false"), ("SPOTIFY_CLIENT_ID", ""), ("SPOTIFY_CLIENT_SECRET", "")];
    if let Some((code, stdout, stderr)) = artisan(&["koel:fetch-artwork"], &env) {
        assert_eq!((code, stdout.as_str(), stderr.as_str()), (1, result.output(), result.error_output()));
    }
}

#[laravel::test(app = with_spotify)]
async fn fetch_artwork(app: Application) -> laravel::Result<()> {
    let disk = prepare(&app);
    let _http = spotify_http().prevent_stray_requests();
    let encyclopedia = FakeEncyclopedia::default().install(&app);
    let artist = create!(Artist::factory() { image: "" }).await?;
    let album = create!(Album::factory() { cover: "" }).await?;

    let result = app.command("koel:fetch-artwork").await;

    result.assert_successful();
    assert!(encyclopedia.artist_lookups() >= 1);
    assert!(encyclopedia.album_lookups() >= 1);
    let image = Artist::find_or_fail(artist.id.clone()).await?.image.expect("the artist's image");
    let cover = Album::find_or_fail(album.id.clone()).await?.cover.expect("the album's cover");
    assert!(!image.is_empty() && !cover.is_empty());
    assert!(disk.exists(&image).await?);
    assert!(disk.exists(&cover).await?);
    result
        .assert_output_contains("Fetching artist images...")
        .assert_output_contains("Fetching album covers...")
        .assert_output_contains("All done!");
    Ok(())
}

#[laravel::test(app = with_spotify)]
async fn forget_cached_album_information_before_fetching(app: Application) -> laravel::Result<()> {
    let disk = prepare(&app);
    let _http = spotify_http().prevent_stray_requests();
    let encyclopedia = FakeEncyclopedia::default().install(&app);
    let album = create!(Album::factory() { cover: "" }).await?;
    let artist = album.artist().first().await?.unwrap();
    let key = app::helpers::cache_key(&[&"album information", &album.name(), &artist.name()]);
    laravel::cache::put(&key, &AlbumInformation::make(None, None, Text::default(), Vec::new()), 1.day()).await?;

    // The primed entry makes the ordering observable: only a run that forgets it before looking
    // the album up reaches the encyclopedia at all.
    let result = app.command("koel:fetch-artwork --delay=0").await;

    result.assert_successful();
    assert_eq!(encyclopedia.album_lookups(), 1, "the cached entry was fetched over");
    assert!(
        laravel::cache::get::<AlbumInformation>(&key).await?.is_some(),
        "the fresh entry outlived the forget"
    );
    let cover = Album::find_or_fail(album.id.clone()).await?.cover.expect("the album's cover");
    assert!(disk.exists(&cover).await?);
    Ok(())
}
