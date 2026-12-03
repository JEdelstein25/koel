//! Ports of tests/Feature/Commands/FetchMbidsCommandTest.php.
//!
//! PHP mocks the encyclopedia pipeline steps; here they run for real against faked MusicBrainz
//! HTTP, answering what PHP's mocks return. The command's limiter is swapped for one whose waits
//! move the application's frozen clock, so nothing really waits.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use std::process::Command;

use app::models::{Album, Artist, Song};
use app::services::integrations::musicbrainz_rate_limiter::{MusicBrainzRateLimiter, Sleep};
use laravel::http::client;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::json;

const ARTIST_SEARCH: &str = "musicbrainz.org/ws/2/artist?*";
const RELEASE_SEARCH: &str = "musicbrainz.org/ws/2/release?*";
const RECORDINGS: &str = "musicbrainz.org/ws/2/release/*inc=recordings";

/// MusicBrainz finds `found-artist-mbid` for any artist name.
fn fake_artist_lookup(http: client::HttpFake) -> client::HttpFake {
    http.with(
        ARTIST_SEARCH,
        client::response().json(json!({ "artists": [{ "id": "found-artist-mbid" }] })),
    )
}

/// MusicBrainz finds the release `found-album-mbid` for any album, with a track of each title
/// whose recording is `found-recording-mbid`.
fn fake_album_lookups(http: client::HttpFake, titles: &[&str]) -> client::HttpFake {
    let tracks: Vec<serde_json::Value> = titles
        .iter()
        .map(|title| json!({ "title": title, "recording": { "id": "found-recording-mbid" } }))
        .collect();

    http.with(
        RELEASE_SEARCH,
        client::response().json(json!({ "releases": [{ "id": "found-album-mbid" }] })),
    )
    .with(
        RECORDINGS,
        client::response().json(json!({ "media": [{ "tracks": tracks }] })),
    )
}

/// A limiter whose waits move `app`'s frozen clock, as PHP's `Sleep::fake(syncWithCarbon: true)`
/// does, and the waits it made.
fn limiter(app: &Application) -> (MusicBrainzRateLimiter, Arc<Mutex<Vec<Duration>>>) {
    app.freeze_time();
    let slept = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&slept);
    let clock = app.clone();
    let sleep: Sleep = Arc::new(move |duration| {
        record.lock().unwrap().push(duration);
        clock.travel(duration);
        Box::pin(async {})
    });

    (MusicBrainzRateLimiter::new("sync").sleep_with(sleep), slept)
}

/// The command's limiter, giving out every slot right away.
fn unlimited(app: &Application) {
    app.swap(MusicBrainzRateLimiter::new("sync").request_interval(Duration::ZERO));
}

fn disabled() -> Application {
    app::testing::configure().with_env("USE_MUSICBRAINZ", "false").create()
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

async fn artist(name: &str, mbid: Option<&str>) -> laravel::Result<Artist> {
    create!(Artist::factory() {
        raw_name: name,
        mbid: mbid,
    })
    .await
}

async fn album_of(artist: &Artist, name: &str, mbid: Option<&str>) -> laravel::Result<Album> {
    create!(Album::factory() {
        artist: artist,
        artist_name: artist.name(),
        raw_name: name,
        mbid: mbid,
    })
    .await
}

async fn song_of(album: &Album, title: &str, mbid: Option<&str>) -> laravel::Result<Song> {
    create!(Song::factory() {
        album: album,
        raw_title: title,
        mbid: mbid,
    })
    .await
}

#[laravel::test]
async fn fill_in_missing_identifiers(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let _http = fake_album_lookups(
        fake_artist_lookup(client::fake()),
        &["Schism"],
    )
    .prevent_stray_requests();

    let artist = artist("Tool", None).await?;
    let album = album_of(&artist, "Lateralus", None).await?;
    let song = song_of(&album, "Schism", None).await?;

    let result = app.command("koel:fetch-mbids").await;

    result
        .assert_successful()
        .assert_output_contains("Looking up 1 album.")
        .assert_output_contains("Looking up 1 artist.");
    assert_eq!(Artist::find_or_fail(artist.id.clone()).await?.mbid.as_deref(), Some("found-artist-mbid"));
    assert_eq!(Album::find_or_fail(album.id.clone()).await?.mbid.as_deref(), Some("found-album-mbid"));
    assert_eq!(Song::find_or_fail(song.id.clone()).await?.mbid.as_deref(), Some("found-recording-mbid"));
    Ok(())
}

#[laravel::test]
async fn name_what_it_is_looking_up(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let _http = fake_album_lookups(
        fake_artist_lookup(client::fake()),
        &[],
    )
    .prevent_stray_requests();

    let artist = artist("Aphex Twin", None).await?;
    album_of(&artist, "Selected Ambient Works 85-92", None).await?;

    app.command("koel:fetch-mbids")
        .await
        .assert_successful()
        .assert_output_contains("Selected Ambient Works 85-92 - Aphex Twin")
        .assert_output_contains("Aphex Twin");
    Ok(())
}

#[laravel::test]
async fn count_the_entities_it_looks_up(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let _http = fake_artist_lookup(client::fake()).prevent_stray_requests();

    for index in 1..=3 {
        artist(&format!("Artist {index}"), None).await?;
    }

    app.command("koel:fetch-mbids")
        .await
        .assert_successful()
        .assert_output_contains("Looking up 3 artists.");
    Ok(())
}

#[laravel::test]
async fn fill_in_song_identifiers_on_an_album_that_already_has_one(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let _http = fake_album_lookups(
        fake_artist_lookup(client::fake()),
        &["Schism"],
    )
    .prevent_stray_requests();

    let artist = artist("Tool", Some("artist-mbid-from-tags")).await?;
    let album = album_of(&artist, "Lateralus", Some("album-mbid-from-tags")).await?;
    let song = song_of(&album, "Schism", None).await?;

    app.command("koel:fetch-mbids").await.assert_successful();

    assert_eq!(Song::find_or_fail(song.id.clone()).await?.mbid.as_deref(), Some("found-recording-mbid"));
    assert_eq!(
        Album::find_or_fail(album.id.clone()).await?.mbid.as_deref(),
        Some("album-mbid-from-tags")
    );
    Ok(())
}

#[laravel::test]
async fn leave_existing_identifiers_alone(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let http = client::fake().prevent_stray_requests();

    let artist = artist("Tool", Some("artist-mbid-from-tags")).await?;
    let album = album_of(&artist, "Lateralus", Some("album-mbid-from-tags")).await?;
    let song = song_of(&album, "Schism", Some("recording-mbid-from-tags")).await?;

    app.command("koel:fetch-mbids")
        .await
        .assert_successful()
        .assert_output_contains("Every album, artist and song already has an identifier.");

    assert_eq!(Artist::find_or_fail(artist.id.clone()).await?.mbid.as_deref(), Some("artist-mbid-from-tags"));
    assert_eq!(Album::find_or_fail(album.id.clone()).await?.mbid.as_deref(), Some("album-mbid-from-tags"));
    assert_eq!(Song::find_or_fail(song.id.clone()).await?.mbid.as_deref(), Some("recording-mbid-from-tags"));
    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn skip_unknown_albums_and_artists(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let http = client::fake().prevent_stray_requests();

    let unknown_artist = artist(Artist::UNKNOWN_NAME, None).await?;
    artist(Artist::VARIOUS_NAME, None).await?;
    album_of(&unknown_artist, Album::UNKNOWN_NAME, None).await?;

    app.command("koel:fetch-mbids")
        .await
        .assert_successful()
        .assert_output_contains("Every album, artist and song already has an identifier.");

    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn wait_for_the_shared_musicbrainz_slot_instead_of_giving_up(app: Application) -> laravel::Result<()> {
    let (limiter, waits) = limiter(&app);
    let limiter = limiter.request_interval(Duration::from_secs(1));
    app.swap(limiter.clone());

    // The shared slot is taken; the command waits for the next one instead of refusing to run.
    limiter.take_request_slot().await?;
    let _http = fake_artist_lookup(client::fake()).prevent_stray_requests();
    artist("Tool", None).await?;

    app.command("koel:fetch-mbids").await.assert_successful();

    assert!(!waits.lock().unwrap().is_empty(), "the command waited for a slot");
    Ok(())
}

#[laravel::test(app = disabled)]
async fn refuse_to_run_when_musicbrainz_is_disabled(app: Application) {
    let result = app.command("koel:fetch-mbids").await;

    result
        .assert_failed()
        .assert_output_contains("MusicBrainz is disabled. Enable it before running this command.");

    // The same bytes as `php artisan koel:fetch-mbids`, which touches no database on this path.
    if let Some((code, stdout, stderr)) = artisan(&["koel:fetch-mbids"], &[("USE_MUSICBRAINZ", "false")]) {
        assert_eq!((code, stdout.as_str(), stderr.as_str()), (1, result.output(), result.error_output()));
    }
}
