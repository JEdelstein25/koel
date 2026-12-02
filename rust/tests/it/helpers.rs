//! The helpers' behavior beyond input and output, which tests/helpers_php_parity.rs checks
//! against PHP: the request's host, directories they create, and identifiers tests freeze. Ports
//! the rest of PHP's tests/Unit/HelperTest.php and tests/Unit/Helpers/ImageStoragePathTest.php.

use app::helpers::{self, TestableIdentifier, Ulid, Uuid};
use app::services::streamer::audio_url_signer::UrlSigner;
use laravel::testing::prelude::*;
use regex::Regex;
use serde_json::json;

fn app_with(env: &[(&str, &str)]) -> Application {
    app::testing::configure()
        .with_envs(env.iter().map(|(key, value)| (key.to_string(), value.to_string())))
        .with_routing(|routing, _| {
            routing.api(|route| {
                route.get("/urls", async || {
                    Json(json!({
                        "base_url": helpers::base_url(),
                        "app_url": helpers::app_url("/#/reset-password/payload"),
                        "static_url": helpers::static_url(Some("img/logo.svg")),
                        "image_storage_url": helpers::image_storage_url(Some("cover.webp")),
                        "play_url": UrlSigner::current().song_play_url("song", 1.0, Some("user"), false, &[], 0),
                        "uuid": Uuid::generate(),
                    }))
                });
            });
        })
        .create()
}

fn app_on_music_example() -> Application {
    app_with(&[("APP_URL", "https://music.example.com/")])
}

fn app_with_asset_url() -> Application {
    app_with(&[
        ("APP_URL", "https://music.example.com/"),
        ("ASSET_URL", "https://cdn.example.com"),
    ])
}

#[laravel::test(app = app_on_music_example)]
async fn base_url_follows_the_host_the_request_came_in_on_and_app_url_does_not(app: Application) {
    app.get("/api/urls")
        .header("host", "evil.example")
        .await
        .assert_ok()
        .assert_json(json!({
            "base_url": "https://evil.example/",
            "app_url": "https://music.example.com/#/reset-password/payload",
            "static_url": "https://evil.example/img/logo.svg",
        }));
}

#[laravel::test(app = app_with_asset_url)]
async fn base_url_points_at_the_application_even_when_assets_are_served_from_elsewhere(app: Application) {
    app.get("/api/urls")
        .header("host", "music.example.com")
        .await
        .assert_ok()
        .assert_json(json!({
            "base_url": "https://music.example.com/",
            "static_url": "https://cdn.example.com/img/logo.svg",
        }));
}

fn app_forcing_https() -> Application {
    // A plain-HTTP origin, as behind a proxy that terminates TLS...
    app_with(&[("APP_URL", "http://music.example.com/"), ("FORCE_HTTPS", "true")])
}

fn app_forcing_https_with_asset_url() -> Application {
    app_with(&[
        ("APP_URL", "http://music.example.com/"),
        ("FORCE_HTTPS", "true"),
        ("ASSET_URL", "http://assets.example.com"),
    ])
}

// PHP's ForceHttps middleware forces the scheme url() and asset() format their root with, so the base
// URL and static URLs (signed play and radio URLs and stored images among them) are https behind a
// plain-HTTP proxy...
#[laravel::test(app = app_forcing_https)]
async fn base_and_static_urls_are_https_when_force_https_is_on(app: Application) {
    app.get("/api/urls")
        .header("host", "music.example.com")
        .await
        .assert_ok()
        .assert_json(json!({
            "base_url": "https://music.example.com/",
            "static_url": "https://music.example.com/img/logo.svg",
            "image_storage_url": "https://music.example.com/storage/images/cover.webp",
        }))
        .assert_json_path_where("play_url", |url: String| {
            url.starts_with("https://music.example.com/play/song?expires=")
        });
}

#[laravel::test(app = app_forcing_https_with_asset_url)]
async fn force_https_leaves_asset_url_as_set(app: Application) {
    app.get("/api/urls")
        .await
        .assert_ok()
        .assert_json(json!({
            "base_url": "https://music.example.com/",
            "static_url": "http://assets.example.com/img/logo.svg",
        }));
}

/// An app based in `directory`. It needs no database, so it skips the test database.
fn app_with_paths_in(directory: &std::path::Path) -> Application {
    app::configure()
        .for_testing(directory)
        .with_env("ARTIFACTS_PATH", directory.join("artifacts").to_string_lossy())
        .create()
}

#[laravel::test]
async fn image_storage_path_creates_the_image_directory_unless_told_not_to() {
    // The app lives in `rust/`, next to the repository's public directory...
    let root = tempfile::tempdir().unwrap();
    let images = root.path().join("public/storage/images");
    std::fs::create_dir_all(root.path().join("rust")).unwrap();

    app_with_paths_in(&root.path().join("rust"))
        .scope(async || {
            let path = helpers::image_storage_path(Some("cover.webp"), false).unwrap().unwrap();
            assert_eq!(path, root.path().join("rust/../public/storage/images/cover.webp"));
            assert!(!images.exists());

            helpers::image_storage_path(Some("cover.webp"), true).unwrap();
            assert!(images.is_dir());
            assert!(!path.exists());

            assert_eq!(helpers::image_storage_path(None, true).unwrap(), None);
        })
        .await;
}

#[laravel::test]
async fn artifact_path_creates_the_directory_a_path_lives_in() {
    let base = tempfile::tempdir().unwrap();
    let artifacts = base.path().join("artifacts");

    app_with_paths_in(base.path())
        .scope(async || {
            let file = helpers::artifact_path(Some("transcodes/song.mp3"), true).unwrap();
            assert_eq!(file, artifacts.join("transcodes/song.mp3"));
            assert!(artifacts.join("transcodes").is_dir());
            assert!(!file.exists());

            helpers::artifact_path(Some("podcasts/"), true).unwrap();
            assert!(artifacts.join("podcasts").is_dir());

            helpers::artifact_path(Some("previews/clip.mp3"), false).unwrap();
            assert!(!artifacts.join("previews").exists());
        })
        .await;
}

#[laravel::test]
fn identifiers_are_new_each_time_and_in_koels_format() {
    let uuid = Regex::new(&format!("^{}$", Uuid::REGEX)).unwrap();
    let ulid = Regex::new("^[0-9a-hjkmnp-tv-z]{26}$").unwrap();

    assert!(uuid.is_match(&Uuid::generate()));
    assert!(ulid.is_match(&Ulid::generate()));
    assert_ne!(Uuid::generate(), Uuid::generate());
    assert_ne!(Ulid::generate(), Ulid::generate());
}

#[laravel::test]
fn a_frozen_identifier_holds_until_it_is_unfrozen(_app: Application) {
    assert_eq!(
        Uuid::freeze(Some("11111111-1111-1111-1111-111111111111")),
        "11111111-1111-1111-1111-111111111111"
    );
    assert_eq!(Uuid::generate(), "11111111-1111-1111-1111-111111111111");
    assert_eq!(Uuid::generate(), "11111111-1111-1111-1111-111111111111");
    assert_ne!(Ulid::generate(), Ulid::generate());

    let frozen = Ulid::freeze(None);
    assert_eq!(Ulid::generate(), frozen);

    Uuid::unfreeze();
    assert_ne!(Uuid::generate(), "11111111-1111-1111-1111-111111111111");
    assert_eq!(Ulid::generate(), frozen);
}

#[laravel::test]
fn get_mtime_reads_the_modification_time_or_falls_back_to_now() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let an_hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    file.as_file().set_modified(an_hour_ago).unwrap();

    let expected = an_hour_ago.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    assert_eq!(helpers::get_mtime(file.path()), i64::try_from(expected).unwrap());

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let missing = helpers::get_mtime("/no/such/file");
    assert!((i64::try_from(now).unwrap()..=i64::try_from(now).unwrap() + 1).contains(&missing));
}

#[laravel::test(app = app_on_music_example)]
async fn requests_see_the_identifier_their_test_froze(app: Application) {
    Uuid::freeze(Some("22222222-2222-2222-2222-222222222222"));

    app.get("/api/urls")
        .await
        .assert_json(json!({ "uuid": "22222222-2222-2222-2222-222222222222" }));
}

/// `json_encode` prints floats as PHP's does (recorded from PHP 8.4), and leaves numbers inside
/// strings alone.
#[test]
fn json_encode_prints_floats_as_php_does() {
    let value = json!({
        "a\"1.5e3\\": "1.5e3 / é",
        "n": [1e16, 1e17, 0.0001, 0.00001, 0.000123, 123456789012345678.0, 1.5e300, -1.0e-5, 5e-324, -0.0, 7.0, 0.1, 3],
    });

    assert_eq!(
        helpers::json_encode(&value),
        r#"{"a\"1.5e3\\":"1.5e3 \/ \u00e9","n":[10000000000000000,1.0e+17,0.0001,1.0e-5,0.000123,1.2345678901234568e+17,1.5e+300,-1.0e-5,5.0e-324,-0,7,0.1,3]}"#
    );
}
