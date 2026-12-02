//! Port of tests/Integration/Services/Integrations/ITunesServiceTest.php and
//! tests/Feature/ViewSongOnITunesTest.php, against faked iTunes answers. PHP's tests set the
//! affiliate ID to `foo`; it's fixed in koel's config, so these expect koel's `1000lsGu`.

use app::models::{Album, Artist, User};
use app::services::integrations::itunes;
use app::services::token_manager;
use app::testing::{sent_path, sent_query};
use laravel::cache;
use laravel::http::client;
use laravel::model::create;
use laravel::testing::prelude::*;
use std::collections::BTreeMap;

fn without_itunes() -> Application {
    app::testing::configure().with_env("USE_ITUNES", "false").create()
}

async fn queen_album() -> laravel::Result<Album> {
    let queen = create!(Artist::factory() { raw_name: "Queen" }).await?;
    create!(Album::factory() {
        artist: &queen,
        raw_name: "A Night at the Opera",
    })
    .await
}

#[laravel::test]
async fn configuration(_app: Application) {
    assert!(itunes::used());
}

#[laravel::test(app = without_itunes)]
async fn configuration_off(_app: Application) {
    assert!(!itunes::used());
}

#[laravel::test]
async fn get_track_url(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with(
            "itunes.apple.com/search*",
            json!({ "resultCount": 1, "results": [{ "trackViewUrl": "https://itunes.apple.com/bar" }] }),
        )
        .prevent_stray_requests();
    let album = queen_album().await?;

    assert_eq!(
        itunes::get_track_url("Bohemian Rhapsody", &album).await.as_deref(),
        Some("https://itunes.apple.com/bar?at=1000lsGu")
    );
    // PHP's key for the same lookup.
    assert_eq!(
        cache::get::<String>("8eca87872691f06f3cc6f2fbe6b3c528")
            .await?
            .as_deref(),
        Some("https://itunes.apple.com/bar?at=1000lsGu")
    );

    let [request] = http.sent().try_into().unwrap();
    assert_eq!(sent_path(&request), "https://itunes.apple.com/search");
    assert_eq!(
        sent_query(&request),
        BTreeMap::from(
            [
                ("term", "Bohemian Rhapsody A Night at the Opera Queen"),
                ("media", "music"),
                ("entity", "song"),
                ("limit", "1"),
            ]
            .map(|(key, value)| (key.to_owned(), value.to_owned()))
        )
    );

    // A week in the cache: the second lookup doesn't ask iTunes again.
    itunes::get_track_url("Bohemian Rhapsody", &album).await;
    assert_eq!(http.sent().len(), 1);

    Ok(())
}

#[laravel::test]
async fn get_track_url_keeps_the_tracks_own_query(_app: Application) -> laravel::Result<()> {
    let _http = client::fake()
        .with(
            "itunes.apple.com/search*",
            json!({ "resultCount": 1, "results": [{ "trackViewUrl": "https://itunes.apple.com/bar?uo=4" }] }),
        )
        .prevent_stray_requests();

    assert_eq!(
        itunes::get_track_url("Bohemian Rhapsody", &Album::factory().create().await?)
            .await
            .as_deref(),
        Some("https://itunes.apple.com/bar?uo=4&at=1000lsGu")
    );

    Ok(())
}

#[laravel::test]
async fn get_track_url_leaves_out_unknown_and_various_names(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("itunes.apple.com/search*", json!({ "resultCount": 0, "results": [] }))
        .prevent_stray_requests();
    let various = create!(Artist::factory() { raw_name: Artist::VARIOUS_NAME }).await?;
    let album = create!(Album::factory() {
        artist: &various,
        raw_name: Album::UNKNOWN_NAME,
    })
    .await?;

    assert_eq!(itunes::get_track_url("Fear of the Dark", &album).await, None);
    let [request] = http.sent().try_into().unwrap();
    assert_eq!(sent_query(&request)["term"], "Fear of the Dark");

    Ok(())
}

#[laravel::test]
async fn get_track_url_is_none_when_itunes_fails(_app: Application) -> laravel::Result<()> {
    let _http = client::fake()
        .with("itunes.apple.com/search*", 503)
        .prevent_stray_requests();

    assert_eq!(
        itunes::get_track_url("Bohemian Rhapsody", &queen_album().await?).await,
        None
    );

    Ok(())
}

#[laravel::test]
async fn get_podcast_feed_url(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with(
            "itunes.apple.com/lookup*",
            json!({ "resultCount": 1, "results": [{ "feedUrl": "https://feeds.simplecast.com/PpzWFGhg" }] }),
        )
        .prevent_stray_requests();

    assert_eq!(
        itunes::get_podcast_feed_url("917918570").await?.as_deref(),
        Some("https://feeds.simplecast.com/PpzWFGhg")
    );
    let [request] = http.sent().try_into().unwrap();
    assert_eq!(sent_path(&request), "https://itunes.apple.com/lookup");
    assert_eq!(sent_query(&request)["id"], "917918570");
    assert_eq!(sent_query(&request)["entity"], "podcast");

    Ok(())
}

#[laravel::test]
async fn redirect_to_itunes_with_api_token_in_query(app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with(
            "itunes.apple.com/search*",
            json!({ "resultCount": 1, "results": [{ "trackViewUrl": "https://itunes.apple.com/track" }] }),
        )
        .prevent_stray_requests();
    let album = queen_album().await?;
    let token = token_manager::create_token(&User::factory().create().await?, &["*"]).await?;

    app.get(format!(
        "/itunes/song/{}?q=Fear%20of%20the%20Dark&api_token={}",
        album.id, token.plain_text_token
    ))
    .await
    .assert_redirect_to("https://itunes.apple.com/track?at=1000lsGu");

    let [request] = http.sent().try_into().unwrap();
    assert_eq!(
        sent_query(&request)["term"],
        "Fear of the Dark A Night at the Opera Queen"
    );

    Ok(())
}

#[laravel::test]
async fn not_found_on_itunes(app: Application) -> laravel::Result<()> {
    let _http = client::fake()
        .with("itunes.apple.com/search*", json!({ "resultCount": 0, "results": [] }))
        .prevent_stray_requests();
    let album = queen_album().await?;
    let token = token_manager::create_token(&User::factory().create().await?, &["*"]).await?;

    app.get(format!(
        "/itunes/song/{}?q=Nope&api_token={}",
        album.id, token.plain_text_token
    ))
    .await
    .assert_status(404)
    .assert_see("Koel can&#039;t find such a song on iTunes Store.");

    Ok(())
}

#[laravel::test]
async fn the_query_token_must_be_valid(app: Application) -> laravel::Result<()> {
    let _http = client::fake().prevent_stray_requests();
    let album = queen_album().await?;
    let token = token_manager::create_token(&User::factory().create().await?, &["*"]).await?;

    // The bearer token authenticates, but the token in the query is no one's...
    app.get(format!("/itunes/song/{}?q=a&api_token=nope", album.id))
        .token(&token.plain_text_token)
        .await
        .assert_status(401)
        .assert_see("Unauthorized");

    Ok(())
}
