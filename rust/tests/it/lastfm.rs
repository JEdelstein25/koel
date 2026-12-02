//! Port of tests/Integration/Services/Integrations/LastfmServiceTest.php against fakes answering
//! with the PHP fixtures in tests/fixtures/lastfm/, plus known answers from the legacy app in
//! fixtures/lastfm/php-answers.json (regenerate with `php fixtures/lastfm/lastfm.php
//! <legacy-koel-path>`): request signatures, the exact URLs and signed form bodies PHP's
//! connector sends, Last.fm text formatting, and the rich text sanitizer.

use app::cache::KEY_PREFIX;
use app::http::integrations::lastfm;
use app::models::{Album, Artist, EncyclopediaCache, Organization, Song, User, UserPreferences};
use app::services::integrations::lastfm_service;
use app::services::rich_text_sanitizer::sanitize;
use app::testing::http_fixture;
use laravel::cache;
use laravel::http::client;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const ENDPOINT: &str = "https://ws.audioscrobbler.com/2.0/";

fn answers() -> Value {
    serde_json::from_str(include_str!("../fixtures/lastfm/php-answers.json")).unwrap()
}

/// PHP's request for `name` in php-answers.json: `(method, uri, body)`.
fn php_request(name: &str) -> (String, String, String) {
    let request = &answers()["requests"][name];
    let text = |field: &str| request[field].as_str().unwrap().to_owned();

    (text("method"), text("uri"), text("body"))
}

fn with_lastfm() -> Application {
    app::testing::configure()
        .with_envs([("LASTFM_API_KEY", "key"), ("LASTFM_API_SECRET", "secret")])
        .create()
}

fn without_secret() -> Application {
    app::testing::configure()
        .with_envs([("LASTFM_API_KEY", "key"), ("LASTFM_API_SECRET", "")])
        .create()
}

async fn owner() -> laravel::Result<User> {
    let preferences = UserPreferences::default()
        .set("lastfm_session_key", json!("my_key"))?
        .to_column()?;

    create!(User {
        organization_id: Organization::default_organization().await?.id,
        name: "Last.fm User",
        email: "lastfm@koel.test",
        password: "secret-password",
        preferences: preferences,
    })
    .await
}

/// The test's user, created on first use: songs, albums and artists need an owner.
async fn user() -> laravel::Result<User> {
    match User::query().filter(User::email.eq("lastfm@koel.test")).first().await? {
        Some(user) => Ok(user),
        None => owner().await,
    }
}

async fn artist(name: &str) -> laravel::Result<Artist> {
    create!(Artist {
        user_id: user().await?.id,
        raw_name: name
    })
    .await
}

async fn album(name: &str, artist: &Artist) -> laravel::Result<Album> {
    create!(Album {
        user_id: user().await?.id,
        artist: artist,
        artist_name: artist.name(),
        raw_name: name,
    })
    .await
}

/// The song php-answers.json's requests are for: "Glósóli & more" by Sigur Rós on `album_name`,
/// 225.123 seconds long.
async fn song(owner: &User, album_name: &str) -> laravel::Result<Song> {
    let artist = artist("Sigur Rós").await?;
    let album = album(album_name, &artist).await?;

    create!(Song {
        owner_id: owner.id,
        artist_id: artist.id.clone(),
        artist_name: artist.name(),
        album_id: album.id.clone(),
        album_name: album.name(),
        raw_title: "Glósóli & more",
        length: 225.123,
        raw_lyrics: "",
        path: "/music/glosoli.mp3",
        mtime: 1_i64,
    })
    .await
}

fn fake(fixture: &str) -> client::HttpFake {
    client::fake()
        .with("ws.audioscrobbler.com/*", http_fixture(&format!("lastfm/{fixture}")))
        .prevent_stray_requests()
}

/// Asserts the one request sent is PHP's request `name`, byte for byte.
fn assert_sent_as_php(http: &client::HttpFake, name: &str) {
    let (method, uri, body) = php_request(name);
    let [sent] = http.sent().try_into().unwrap();

    assert_eq!(sent.method().as_str(), method, "{name}: method");
    assert_eq!(sent.url(), uri, "{name}: URL");
    assert_eq!(String::from_utf8_lossy(sent.body()), body, "{name}: body");
    if method == "POST" {
        assert_eq!(
            sent.header("content-type"),
            Some("application/x-www-form-urlencoded"),
            "{name}: content type"
        );
    }
}

#[test]
fn signature_matches_php_for_fixed_parameters() {
    for case in answers()["signatures"].as_array().unwrap() {
        let parameters: Vec<(&str, String)> = case["parameters"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(name, value)| {
                let value = match value {
                    Value::String(text) => text.clone(),
                    // json_encode wrote PHP's 10.0 as 10, the text PHP concatenates it as.
                    Value::Number(number) => number.to_string(),
                    _ => unreachable!(),
                };
                (name.as_str(), value)
            })
            .collect();

        assert_eq!(
            lastfm::signature(&parameters, case["secret"].as_str().unwrap()),
            case["signature"].as_str().unwrap(),
            "{case}"
        );
    }
}

#[test]
fn format_lastfm_text_and_sanitize_like_php() {
    for case in answers()["lastfm_text"].as_array().unwrap() {
        let formatted = lastfm::format_lastfm_text(case["input"].as_str());
        assert_eq!(
            formatted,
            case["formatted"].as_str().unwrap(),
            "formatting {}",
            case["input"]
        );
        assert_eq!(
            sanitize(&formatted).unwrap_or_default(),
            case["output"].as_str().unwrap(),
            "sanitizing {}",
            case["input"]
        );
    }
}

#[test]
fn sanitize_like_html_purifier() {
    for case in answers()["sanitized"].as_array().unwrap() {
        assert_eq!(
            sanitize(case["input"].as_str().unwrap()).as_deref(),
            case["output"].as_str(),
            "sanitizing {}",
            case["input"]
        );
    }
}

#[test]
fn build_the_authorization_url_like_php() {
    let case = &answers()["authorization_url"];

    assert_eq!(
        lastfm_service::authorization_url(case["key"].as_str().unwrap(), case["callback"].as_str().unwrap()),
        case["url"].as_str().unwrap()
    );
}

#[laravel::test(app = with_lastfm)]
async fn keep_artist_information_when_the_default_cache_is_cleared(_app: Application) -> laravel::Result<()> {
    let http = fake("artist.json");
    let artist = artist("Kamelot").await?;

    let first = lastfm_service::get_artist_information(&artist).await;
    cache::flush().await?;

    assert!(first.is_some());
    assert_eq!(first, lastfm_service::get_artist_information(&artist).await);
    http.assert_sent_count(1);

    // Under PHP's cache prefix, and for a month.
    let [row] = EncyclopediaCache::query().get().await?.try_into().unwrap();
    assert!(row.key.starts_with(KEY_PREFIX), "{}", row.key);
    let month = row.expiration - laravel::now().timestamp().as_second();
    assert!((28 * 86_400..=31 * 86_400).contains(&month), "{month}");
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn keep_album_information_when_the_default_cache_is_cleared(_app: Application) -> laravel::Result<()> {
    let http = fake("album.json");
    let album = album("Epica", &artist("Kamelot").await?).await?;

    let first = lastfm_service::get_album_information(&album).await;
    cache::flush().await?;

    assert!(first.is_some());
    assert_eq!(first, lastfm_service::get_album_information(&album).await);
    http.assert_sent_count(1);
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn get_artist_information(_app: Application) -> laravel::Result<()> {
    let http = fake("artist.json");
    let artist = artist("Kamelot").await?;

    let info = lastfm_service::get_artist_information(&artist).await.unwrap();

    let [sent] = http.sent().try_into().unwrap();
    assert_eq!(
        sent.url(),
        format!("{ENDPOINT}?method=artist.getInfo&artist=Kamelot&autocorrect=1&format=json&api_key=key")
    );
    assert_eq!(
        serde_json::to_value(&info)?,
        json!({
            "url": "https://www.last.fm/music/Kamelot",
            "image": null,
            "bio": {
                "summary": "Quisque ut nisi.",
                "full": "Quisque ut nisi. Vestibulum ullamcorper mauris at ligula.",
            },
        })
    );
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn get_artist_information_for_non_existent_artist(_app: Application) -> laravel::Result<()> {
    let _http = fake("artist-notfound.json");

    assert_eq!(
        lastfm_service::get_artist_information(&artist("bar").await?).await,
        None
    );
    // Not found isn't kept: the next lookup asks Last.fm again.
    assert_eq!(EncyclopediaCache::query().count().await?, 0);
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn get_album_information(_app: Application) -> laravel::Result<()> {
    let http = fake("album.json");
    let album = album("Epica", &artist("Kamelot").await?).await?;

    let info = lastfm_service::get_album_information(&album).await.unwrap();

    let [sent] = http.sent().try_into().unwrap();
    assert_eq!(sent.url(), php_request("album_info").1);
    let json = serde_json::to_value(&info)?;
    assert_eq!(
        json,
        json!({
            "url": "https://www.last.fm/music/Kamelot/Epica",
            "cover": null,
            "tracks": [
                { "title": "Track 1", "url": "https://foo/track1", "length": 100 },
                { "title": "Track 2", "url": "https://foo/track2", "length": 150 },
            ],
            "wiki": {
                "summary": "Quisque ut nisi.",
                "full": "Quisque ut nisi. Vestibulum ullamcorper mauris at ligula.",
            },
        })
    );
    // The key order the Vue app and PHP's JSON have.
    assert_eq!(
        serde_json::to_string(&json["tracks"][0])?,
        r#"{"title":"Track 1","length":100,"url":"https://foo/track1"}"#
    );
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn get_album_information_with_single_track(_app: Application) -> laravel::Result<()> {
    let _http = fake("album-single-track.json");
    let album = album("Single", &artist("Kamelot").await?).await?;

    let info = lastfm_service::get_album_information(&album).await.unwrap();

    assert_eq!(
        serde_json::to_value(&info.tracks)?,
        json!([{ "title": "Only Track", "length": 200, "url": "https://foo/only-track" }])
    );
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn get_album_information_for_non_existent_album(_app: Application) -> laravel::Result<()> {
    let _http = fake("album-notfound.json");
    let album = album("Foo", &artist("Kamelot").await?).await?;

    assert_eq!(lastfm_service::get_album_information(&album).await, None);
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn skip_unknown_artists_and_albums(_app: Application) -> laravel::Result<()> {
    let http = fake("artist.json");
    let unknown_artist = artist(Artist::UNKNOWN_NAME).await?;

    assert_eq!(lastfm_service::get_artist_information(&unknown_artist).await, None);
    assert_eq!(
        lastfm_service::get_artist_information(&artist(Artist::VARIOUS_NAME).await?).await,
        None
    );
    assert_eq!(
        lastfm_service::get_album_information(&album("Epica", &unknown_artist).await?).await,
        None
    );
    assert_eq!(
        lastfm_service::get_album_information(&album(Album::UNKNOWN_NAME, &artist("Kamelot").await?).await?).await,
        None
    );
    http.assert_sent_count(0);
    Ok(())
}

#[laravel::test(app = without_secret)]
async fn look_nothing_up_without_the_secret(_app: Application) -> laravel::Result<()> {
    let http = fake("artist.json");

    assert!(lastfm_service::used());
    assert!(!lastfm_service::enabled());
    assert_eq!(
        lastfm_service::get_artist_information(&artist("Kamelot").await?).await,
        None
    );
    assert!(!lastfm_service::is_connected(&user().await?));
    http.assert_sent_count(0);
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn report_a_failed_lookup_as_nothing_found(_app: Application) -> laravel::Result<()> {
    let _http = client::fake()
        .with(
            "ws.audioscrobbler.com/*",
            client::response().body("<html>down</html>").status(503),
        )
        .prevent_stray_requests();

    assert_eq!(
        lastfm_service::get_artist_information(&artist("Kamelot").await?).await,
        None
    );
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn scrobble(_app: Application) -> laravel::Result<()> {
    let http = fake("session-key.json");
    let user = user().await?;

    lastfm_service::scrobble(&song(&user, "Takk...").await?, &user, 100).await;

    assert_sent_as_php(&http, "scrobble");
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn scrobble_without_the_unknown_album(_app: Application) -> laravel::Result<()> {
    let http = fake("session-key.json");
    let user = user().await?;

    lastfm_service::scrobble(&song(&user, Album::UNKNOWN_NAME).await?, &user, 100).await;

    assert_sent_as_php(&http, "scrobble_unknown_album");
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn toggle_love_track(_app: Application) -> laravel::Result<()> {
    let user = user().await?;
    let song = song(&user, "Takk...").await?;

    for (love, name) in [(true, "love"), (false, "unlove")] {
        let http = fake("session-key.json");
        lastfm_service::toggle_love_track(&song, &user, love).await;
        assert_sent_as_php(&http, name);
    }
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn batch_toggle_love_tracks(_app: Application) -> laravel::Result<()> {
    let http = fake("session-key.json");
    let user = user().await?;
    let songs = [song(&user, "Takk...").await?, song(&user, "Takk...").await?];

    lastfm_service::batch_toggle_love_tracks(&songs, &user, true).await;

    let (_, _, body) = php_request("love");
    let sent = http.sent();
    assert_eq!(sent.len(), 2);
    for request in sent {
        assert_eq!(String::from_utf8_lossy(request.body()), body);
    }
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn update_now_playing(_app: Application) -> laravel::Result<()> {
    let http = fake("session-key.json");
    let user = user().await?;

    lastfm_service::update_now_playing(&song(&user, "Takk...").await?, &user).await;

    assert_sent_as_php(&http, "update_now_playing");
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn update_now_playing_without_the_unknown_album(_app: Application) -> laravel::Result<()> {
    let http = fake("session-key.json");
    let user = user().await?;

    lastfm_service::update_now_playing(&song(&user, Album::UNKNOWN_NAME).await?, &user).await;

    assert_sent_as_php(&http, "update_now_playing_unknown_album");
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn get_the_session_key(_app: Application) -> laravel::Result<()> {
    let http = fake("session-key.json");

    assert_eq!(lastfm_service::get_session_key("foo").await?.as_deref(), Some("foo"));
    assert_sent_as_php(&http, "session_key");
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn connect_and_disconnect_a_user(_app: Application) -> laravel::Result<()> {
    let mut user = user().await?;
    assert!(lastfm_service::is_connected(&user));

    lastfm_service::set_user_session_key(&mut user, Some("new-key")).await?;
    let stored = User::find_or_fail(user.id).await?;
    assert_eq!(
        stored.decoded_preferences()?.lastfm_session_key.as_deref(),
        Some("new-key")
    );
    // Encrypted in the column, as PHP keeps it.
    assert!(!stored.preferences.as_deref().unwrap().contains("new-key"));

    lastfm_service::set_user_session_key(&mut user, None).await?;
    assert!(!lastfm_service::is_connected(&User::find_or_fail(user.id).await?));
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn pull_the_user_from_a_connect_state_once(_app: Application) -> laravel::Result<()> {
    let user = user().await?;

    let url = lastfm_service::get_authorization_url(&user).await?;
    let callback = url::Url::parse(&url)
        .unwrap()
        .query_pairs()
        .find(|(name, _)| name == "cb")
        .unwrap()
        .1
        .into_owned();
    let state = url::Url::parse(&callback)
        .unwrap()
        .query_pairs()
        .find(|(name, _)| name == "state")
        .unwrap()
        .1
        .into_owned();

    assert!(
        url.starts_with("https://www.last.fm/api/auth/?api_key=key&cb="),
        "{url}"
    );
    assert!(
        callback.ends_with(&format!("/lastfm/callback?state={state}")),
        "{callback}"
    );
    assert_eq!(state.len(), 40);
    assert_eq!(
        lastfm_service::pull_user_from_connect_state(&state)
            .await?
            .map(|user| user.id),
        Some(user.id)
    );
    assert!(lastfm_service::pull_user_from_connect_state(&state).await?.is_none());
    Ok(())
}
