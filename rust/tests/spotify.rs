//! Ports of tests/Unit/Http/Integrations/Spotify/SpotifyClientTest.php and
//! tests/Unit/Services/Integrations/SpotifyServiceTest.php, against fakes answering with the PHP
//! fixtures in tests/fixtures/spotify/.

use app::services::spotify::{self, ACCESS_TOKEN_CACHE_KEY, SpotifyError};
use app::testing::{http_fixture, sent_path, sent_query};
use laravel::cache;
use laravel::http::Method;
use laravel::http::client::{self, Request};
use laravel::testing::prelude::*;
use serde_json::json;

const TOKEN_URL: &str = "https://accounts.spotify.com/api/token";
const SEARCH_URL: &str = "https://api.spotify.com/v1/search";

fn with_credentials() -> Application {
    app::testing::configure()
        .with_envs([
            ("SPOTIFY_CLIENT_ID", "fake-client-id"),
            ("SPOTIFY_CLIENT_SECRET", "fake-client-secret"),
        ])
        .create()
}

fn fake_spotify(search_fixture: &str) -> client::HttpFake {
    client::fake()
        .with(
            "accounts.spotify.com/api/token",
            json!({ "access_token": "fake-access-token", "token_type": "Bearer", "expires_in": 3600 }),
        )
        .with(
            "api.spotify.com/v1/search*",
            http_fixture(&format!("spotify/{search_fixture}")),
        )
        .prevent_stray_requests()
}

fn is_token_request(request: &Request) -> bool {
    *request.method() == Method::POST && request.url() == TOKEN_URL
}

fn query(pairs: &[(&str, &str)]) -> std::collections::BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

#[laravel::test(app = with_credentials)]
async fn access_token_is_requested_once_then_cached(app: Application) {
    let http = fake_spotify("search-artist.json");

    spotify::search("foo", "track", 1).await.unwrap();
    spotify::search("bar", "track", 1).await.unwrap();

    http.assert_sent_count(3);
    let token_requests: Vec<_> = http.sent().into_iter().filter(is_token_request).collect();
    let [token_request] = token_requests.try_into().unwrap();
    // base64("fake-client-id:fake-client-secret"), as the SDK's Session sends it.
    assert_eq!(
        token_request.header("authorization"),
        Some("Basic ZmFrZS1jbGllbnQtaWQ6ZmFrZS1jbGllbnQtc2VjcmV0")
    );
    assert_eq!(token_request.data(), json!({ "grant_type": "client_credentials" }));
    assert_eq!(
        cache::get::<String>(ACCESS_TOKEN_CACHE_KEY).await.unwrap().as_deref(),
        Some("fake-access-token")
    );

    // PHP caches the token for 59 minutes (3540 seconds).
    app.travel(58.minutes());
    spotify::search("baz", "track", 1).await.unwrap();
    assert_eq!(http.sent().into_iter().filter(is_token_request).count(), 1);

    app.travel(2.minutes());
    spotify::search("qux", "track", 1).await.unwrap();
    assert_eq!(http.sent().into_iter().filter(is_token_request).count(), 2);
}

#[laravel::test(app = with_credentials)]
async fn access_token_is_retrieved_from_cache_when_applicable(_app: Application) {
    cache::put(ACCESS_TOKEN_CACHE_KEY, "cached-access-token", 10.minutes())
        .await
        .unwrap();
    let http = fake_spotify("search-artist.json");

    spotify::search("foo", "track", 1).await.unwrap();

    http.assert_not_sent(is_token_request);
    http.assert_sent(|request| request.has_header("authorization", "Bearer cached-access-token"));
}

#[laravel::test(app = with_credentials)]
async fn call_forwarding(_app: Application) {
    let http = fake_spotify("search-artist.json");

    let found = spotify::search("foo", "track", 1).await.unwrap();

    assert_eq!(found["artists"]["items"][0]["name"], "Kamelot");
    http.assert_sent(|request| {
        *request.method() == Method::GET
            && sent_path(request) == SEARCH_URL
            && sent_query(request) == query(&[("q", "foo"), ("type", "track"), ("limit", "1")])
            && request.has_header("authorization", "Bearer fake-access-token")
    });
}

#[laravel::test]
async fn call_forwarding_fails_if_integration_is_disabled(_app: Application) {
    let http = client::fake();

    let error = spotify::search("foo", "track", 1).await.unwrap_err();

    assert!(matches!(error, SpotifyError::Disabled));
    assert_eq!(error.to_string(), "Spotify integration is disabled.");
    http.assert_nothing_sent();
}

/// The SDK throws on any error status, and a token that never arrived isn't cached.
#[laravel::test(app = with_credentials)]
async fn failed_requests_are_errors(_app: Application) {
    let http = client::fake()
        .with("accounts.spotify.com/*", 400)
        .prevent_stray_requests();
    assert!(matches!(
        spotify::search("foo", "track", 1).await,
        Err(SpotifyError::Http(_))
    ));
    http.assert_sent_count(1);
    assert!(!cache::has(ACCESS_TOKEN_CACHE_KEY).await.unwrap());

    let _http = client::fake()
        .with("accounts.spotify.com/*", json!({ "access_token": "t" }))
        .with("api.spotify.com/*", 404)
        .prevent_stray_requests();
    assert!(matches!(
        spotify::search("foo", "track", 1).await,
        Err(SpotifyError::Http(_))
    ));
}

#[laravel::test(app = with_credentials)]
async fn try_get_artist_image(_app: Application) {
    let http = fake_spotify("search-artist.json");

    assert_eq!(
        spotify::try_get_artist_image("Foo").await.unwrap().as_deref(),
        Some("https://foo/bar.jpg")
    );
    http.assert_sent(|request| {
        sent_path(request) == SEARCH_URL
            && sent_query(request) == query(&[("q", "Foo"), ("type", "artist"), ("limit", "1")])
    });
}

#[laravel::test]
async fn try_get_artist_image_when_service_is_not_enabled(_app: Application) {
    let http = client::fake();

    assert_eq!(spotify::try_get_artist_image("Foo").await.unwrap(), None);
    http.assert_nothing_sent();
}

/// `Artist::is_standard`: Unknown Artist and Various Artists aren't looked up.
#[laravel::test(app = with_credentials)]
async fn try_get_artist_image_skips_non_standard_artists(_app: Application) {
    let http = fake_spotify("search-artist.json");

    assert_eq!(spotify::try_get_artist_image("Unknown Artist").await.unwrap(), None);
    assert_eq!(spotify::try_get_artist_image("Various Artists").await.unwrap(), None);
    http.assert_nothing_sent();
}

#[laravel::test(app = with_credentials)]
async fn try_get_album_image(_app: Application) {
    let http = fake_spotify("search-album.json");

    assert_eq!(
        spotify::try_get_album_cover("Bar", "Foo").await.unwrap().as_deref(),
        Some("https://foo/bar.jpg")
    );
    http.assert_sent(|request| {
        sent_path(request) == SEARCH_URL
            && sent_query(request) == query(&[("q", "Bar artist:Foo"), ("type", "album"), ("limit", "1")])
    });
}

#[laravel::test]
async fn try_get_album_image_when_service_is_not_enabled(_app: Application) {
    let http = client::fake();

    assert_eq!(spotify::try_get_album_cover("Bar", "Foo").await.unwrap(), None);
    http.assert_nothing_sent();
}

/// `Album::is_identifiable`: the album and its artist must both be known. Various Artists albums
/// are still looked up.
#[laravel::test(app = with_credentials)]
async fn try_get_album_image_skips_unidentifiable_albums(_app: Application) {
    let http = fake_spotify("search-album.json");

    assert_eq!(
        spotify::try_get_album_cover("Unknown Album", "Foo").await.unwrap(),
        None
    );
    assert_eq!(
        spotify::try_get_album_cover("Bar", "Unknown Artist").await.unwrap(),
        None
    );
    http.assert_nothing_sent();

    assert!(
        spotify::try_get_album_cover("Bar", "Various Artists")
            .await
            .unwrap()
            .is_some()
    );
}

/// A search without results gives `None`, as `Arr::get` does for a missing path.
#[laravel::test(app = with_credentials)]
async fn no_results_give_none(_app: Application) {
    let _http = client::fake()
        .with("accounts.spotify.com/*", json!({ "access_token": "t" }))
        .with("api.spotify.com/*", json!({ "artists": { "items": [] } }));

    assert_eq!(spotify::try_get_artist_image("Foo").await.unwrap(), None);
}
