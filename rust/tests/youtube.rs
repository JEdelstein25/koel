//! Port of tests/Integration/Services/Integrations/YouTubeServiceTest.php, tests/Feature/YouTubeTest.php
//! and tests/Feature/YouTubeSettingTest.php, against faked YouTube answers. PHP's tests run with
//! `YOUTUBE_API_KEY=foo`, as these do.

use std::path::Path;

use app::models::{Artist, Organization, Setting, Song, User};
use app::services::integrations::youtube;
use app::services::token_manager;
use app::testing::{SharedDatabase, http_fixture, sent_path, sent_query};
use laravel::cache;
use laravel::http::client;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::Value;
use std::collections::BTreeMap;

fn with_key() -> Application {
    app::testing::configure().with_env("YOUTUBE_API_KEY", "foo").create()
}

fn without_key() -> Application {
    app::testing::configure().with_env("YOUTUBE_API_KEY", "").create()
}

async fn snuff() -> laravel::Result<Song> {
    let slipknot = create!(Artist::factory() { raw_name: "Slipknot" }).await?;
    create!(Song::factory() {
        artist: &slipknot,
        raw_title: "Snuff",
    })
    .await
}

async fn token(user: &User) -> laravel::Result<String> {
    Ok(token_manager::create_token(user, &["*"]).await?.plain_text_token)
}

fn search_fixture() -> client::FakeResponse {
    http_fixture("youtube/search.json")
}

#[laravel::test(app = with_key)]
async fn search_videos_related_to_song(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("www.googleapis.com/youtube/v3/search*", search_fixture())
        .prevent_stray_requests();
    let organization = Organization::default_organization().await?;

    let response = youtube::search_videos_related_to_song(&snuff().await?, &organization, "my-token")
        .await?
        .unwrap();

    assert_eq!(
        response["items"][0]["snippet"]["title"],
        "Slipknot - Snuff [OFFICIAL VIDEO]"
    );
    // PHP's key for the same search.
    assert!(cache::get::<Value>("43d0e04621642165c5a3052b884945b9").await?.is_some());

    let [request] = http.sent().try_into().unwrap();
    assert_eq!(sent_path(&request), "https://www.googleapis.com/youtube/v3/search");
    assert_eq!(
        sent_query(&request),
        BTreeMap::from(
            [
                ("part", "snippet"),
                ("type", "video"),
                ("maxResults", "10"),
                ("pageToken", "my-token"),
                ("q", "Snuff Slipknot"),
                ("key", "foo"),
            ]
            .map(|(key, value)| (key.to_owned(), value.to_owned()))
        )
    );

    Ok(())
}

#[laravel::test(app = with_key)]
async fn leave_out_unknown_and_various_artists(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("www.googleapis.com/youtube/v3/search*", search_fixture())
        .prevent_stray_requests();
    let various = create!(Artist::factory() { raw_name: Artist::VARIOUS_NAME }).await?;
    let song = create!(Song::factory() { artist: &various, raw_title: "Snuff" }).await?;

    youtube::search_videos_related_to_song(&song, &Organization::default_organization().await?, "").await?;

    let [request] = http.sent().try_into().unwrap();
    assert_eq!(sent_query(&request)["q"], "Snuff");
    assert_eq!(sent_query(&request)["pageToken"], "");

    Ok(())
}

#[laravel::test(app = with_key)]
async fn retry_a_failed_search_instead_of_caching_the_failure(_app: Application) -> laravel::Result<()> {
    let song = snuff().await?;
    let organization = Organization::default_organization().await?;

    let _http = client::fake()
        .with(
            "www.googleapis.com/youtube/v3/search*",
            client::response().json(json!({ "error": "quotaExceeded" })).status(403),
        )
        .prevent_stray_requests();
    assert_eq!(
        youtube::search_videos_related_to_song(&song, &organization, "").await?,
        None
    );

    let _http = client::fake()
        .with("www.googleapis.com/youtube/v3/search*", search_fixture())
        .prevent_stray_requests();
    let response = youtube::search_videos_related_to_song(&song, &organization, "")
        .await?
        .unwrap();
    assert_eq!(
        response["items"][0]["snippet"]["title"],
        "Slipknot - Snuff [OFFICIAL VIDEO]"
    );

    Ok(())
}

#[laravel::test(app = with_key)]
async fn search_with_the_stored_api_key(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("www.googleapis.com/youtube/v3/search*", search_fixture())
        .prevent_stray_requests();
    let organization = Organization::default_organization().await?;
    youtube::update_api_key(&organization, Some("stored-key")).await?;

    youtube::search_videos_related_to_song(&snuff().await?, &organization, "").await?;

    let [request] = http.sent().try_into().unwrap();
    assert_eq!(sent_query(&request)["key"], "stored-key");

    Ok(())
}

#[laravel::test(app = with_key)]
async fn fall_back_to_the_install_wide_api_key(_app: Application) -> laravel::Result<()> {
    let organization = Organization::default_organization().await?;
    youtube::update_api_key(&organization, Some("stored-key")).await?;
    youtube::update_api_key(&organization, None).await?;

    assert!(!youtube::has_stored_api_key(&organization).await?);
    assert_eq!(youtube::api_key(&organization).await?.as_deref(), Some("foo"));

    Ok(())
}

#[laravel::test(app = with_key)]
async fn a_key_that_does_not_decrypt_counts_as_absent(_app: Application) -> laravel::Result<()> {
    let organization = Organization::default_organization().await?;
    Setting::set("youtube_api_key", "not-a-crypt-payload", Some(&organization)).await?;

    assert!(!youtube::has_stored_api_key(&organization).await?);
    assert_eq!(youtube::api_key(&organization).await?.as_deref(), Some("foo"));

    Ok(())
}

#[laravel::test(app = without_key)]
async fn skip_the_search_without_an_api_key(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();

    assert_eq!(
        youtube::search_videos_related_to_song(
            &Song::factory().create().await?,
            &Organization::default_organization().await?,
            ""
        )
        .await?,
        None
    );
    assert!(http.sent().is_empty());

    Ok(())
}

#[laravel::test(app = with_key)]
async fn search_youtube_videos(app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("www.googleapis.com/youtube/v3/search*", search_fixture())
        .prevent_stray_requests();
    let song = snuff().await?;
    let user = User::factory().create().await?;

    let response = app
        .get(format!("/api/youtube/search/song/{}?pageToken=foo", song.id))
        .token(token(&user).await?)
        .header("accept", "application/json")
        .await;

    response.assert_ok();
    assert_eq!(
        response.json()["items"][0]["snippet"]["title"],
        "Slipknot - Snuff [OFFICIAL VIDEO]"
    );
    let [request] = http.sent().try_into().unwrap();
    assert_eq!(sent_query(&request)["pageToken"], "foo");

    Ok(())
}

#[laravel::test(app = without_key)]
async fn search_without_an_api_key_answers_an_empty_object(app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;
    let user = User::factory().create().await?;

    app.get(format!("/api/youtube/search/song/{}", song.id))
        .token(token(&user).await?)
        .header("accept", "application/json")
        .await
        .assert_ok()
        .assert_exact_json(json!({}));

    Ok(())
}

#[laravel::test(app = with_key)]
async fn save_the_api_key(app: Application) -> laravel::Result<()> {
    let admin = User::factory().admin().create().await?;

    app.put("/api/settings/youtube")
        .token(token(&admin).await?)
        .json(json!({ "api_key": "stored-key" }))
        .await
        .assert_ok()
        .assert_exact_json(json!({ "has_api_key": true, "enabled": true }));

    let organization = Organization::default_organization().await?;
    assert_eq!(youtube::api_key(&organization).await?.as_deref(), Some("stored-key"));

    Ok(())
}

#[laravel::test(app = without_key)]
async fn remove_the_api_key(app: Application) -> laravel::Result<()> {
    let organization = Organization::default_organization().await?;
    youtube::update_api_key(&organization, Some("stored-key")).await?;
    let admin = User::factory().admin().create().await?;

    app.put("/api/settings/youtube")
        .token(token(&admin).await?)
        .json(json!({ "api_key": null }))
        .await
        .assert_ok()
        .assert_exact_json(json!({ "has_api_key": false, "enabled": false }));

    Ok(())
}

#[laravel::test(app = with_key)]
async fn non_admin_cannot_save_the_api_key(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    app.put("/api/settings/youtube")
        .token(token(&user).await?)
        .json(json!({ "api_key": "stored-key" }))
        .await
        .assert_forbidden();

    assert!(!youtube::has_stored_api_key(&Organization::default_organization().await?).await?);

    Ok(())
}

// PHP's `tellAdminsWhetherAnApiKeyIsStored` reads `settings.youtube.has_api_key` from `GET api/data`,
// which PHP still serves; `has_stored_api_key` is what that payload reports.

fn legacy_script() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/php/youtube_key.php")
}

#[laravel::test]
async fn php_and_rust_read_each_others_keys(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_youtube_key") else {
        return Ok(());
    };
    let legacy = app::testing::legacy_php().expect("PHP and the legacy checkout");
    let legacy = legacy.to_str().expect("a UTF-8 path");
    let rust = shared.configure().with_env("YOUTUBE_API_KEY", "").create();

    // PHP saves, Rust reads...
    shared.php(&legacy_script(), &[legacy, "set", "php-saved-key/ü"], "");
    let read = rust
        .scope(async || youtube::api_key(&Organization::default_organization().await?).await)
        .await?;
    assert_eq!(read.as_deref(), Some("php-saved-key/ü"));

    // ...and Rust saves, PHP reads.
    rust.scope(async || {
        youtube::update_api_key(&Organization::default_organization().await?, Some("rust-saved-key")).await
    })
    .await?;
    assert_eq!(shared.php(&legacy_script(), &[legacy, "get"], ""), "rust-saved-key");

    Ok(())
}
