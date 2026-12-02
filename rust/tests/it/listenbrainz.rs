//! Port of tests/Integration/Services/Integrations/ListenBrainzServiceTest.php,
//! tests/Feature/ListenBrainzTest.php, tests/Feature/ScrobbleTest.php,
//! tests/Unit/Services/ScrobbleServiceTest.php, tests/Unit/Jobs/ScrobbleJobTest.php and
//! KoelPlus/PrivateLibraryAccessTest::refuseToScrobbleSomeoneElsesPrivateSong, against faked
//! ListenBrainz and Last.fm answers. PHP's tests mock the scrobblers; these fake their HTTP APIs and
//! check which requests go out instead.

use std::sync::Arc;

use app::enums::Edition;
use app::jobs::Scrobble;
use app::models::{Album, Artist, Organization, Song, User, UserPreferences};
use app::services::integrations::listenbrainz_service as listenbrainz;
use app::services::license::LicenseStatus;
use app::services::scrobble_service;
use app::services::token_manager;
use app::testing::sent_path;
use laravel::http::client;
use laravel::model::create;
use laravel::queue;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const SUBMIT_URL: &str = "https://api.listenbrainz.org/1/submit-listens";

/// PHP's tests run with Last.fm configured (phpunit.xml), as these do.
fn configured() -> Application {
    app::testing::configure()
        .with_envs([
            ("LASTFM_API_KEY", "foo"),
            ("LASTFM_API_SECRET", "bar"),
            // A song route with a non-UUID ID goes to PHP, which nothing answers here.
            ("KOEL_LEGACY_URL", "http://127.0.0.1:9"),
        ])
        .create()
}

/// A user with the given Last.fm session key and ListenBrainz token.
async fn create_user(session_key: Option<&str>, token: Option<&str>) -> laravel::Result<User> {
    let preferences = UserPreferences::default()
        .set("lastfm_session_key", json!(session_key))?
        .set("listenbrainz_token", json!(token))?
        .to_column()?;

    create!(User {
        organization_id: Organization::default_organization().await?.id,
        name: "Scrobbler",
        email: format!("{}@koel.test", laravel::str::random(12)),
        password: "secret-password",
        preferences: preferences,
    })
    .await
}

async fn listenbrainz_user() -> laravel::Result<User> {
    create_user(None, Some("my_token")).await
}

async fn stored_token(user: &User) -> laravel::Result<Option<String>> {
    Ok(User::find_or_fail(user.id)
        .await?
        .decoded_preferences()?
        .listenbrainz_token)
}

async fn token(user: &User) -> laravel::Result<String> {
    Ok(token_manager::create_token(user, &["*"]).await?.plain_text_token)
}

fn fake_listenbrainz() -> client::HttpFake {
    client::fake()
        .with("api.listenbrainz.org/*", client::response().status(200))
        .with("ws.audioscrobbler.com/*", client::response().status(200))
        .prevent_stray_requests()
}

fn fake_validation(response: client::FakeResponse) -> client::HttpFake {
    client::fake()
        .with("api.listenbrainz.org/1/validate-token", response)
        .prevent_stray_requests()
}

/// The JSON body of the one request sent to ListenBrainz.
fn submitted(http: &client::HttpFake) -> Value {
    let sent: Vec<_> = http
        .sent()
        .into_iter()
        .filter(|request| request.url().contains("listenbrainz"))
        .collect();
    let [request] = sent.try_into().unwrap();
    assert_eq!(request.method().as_str(), "POST");
    assert_eq!(sent_path(&request), SUBMIT_URL);
    assert_eq!(request.header("authorization"), Some("Token my_token"));

    serde_json::from_slice(request.body()).unwrap()
}

/// Whether each scrobbler got a request: (Last.fm, ListenBrainz).
fn reached(http: &client::HttpFake) -> (bool, bool) {
    let sent = http.sent();

    (
        sent.iter().any(|request| request.url().contains("audioscrobbler")),
        sent.iter().any(|request| request.url().contains("listenbrainz")),
    )
}

async fn song_with_mbids(song: Option<&str>, album: Option<&str>, artist: Option<&str>) -> laravel::Result<Song> {
    let artist = create!(Artist::factory() { mbid: artist.map(str::to_owned) }).await?;
    let album = create!(Album::factory() {
        artist: &artist,
        mbid: album.map(str::to_owned),
    })
    .await?;

    create!(Song::factory() {
        artist: &artist,
        album: &album,
        mbid: song.map(str::to_owned),
    })
    .await
}

// ListenBrainzServiceTest

#[laravel::test(app = configured)]
async fn scrobble(_app: Application) -> laravel::Result<()> {
    let user = listenbrainz_user().await?;
    let artist = create!(Artist::factory() { raw_name: "Nick Drake" }).await?;
    let album = create!(Album::factory() { artist: &artist, raw_name: "Pink Moon" }).await?;
    let song = create!(Song::factory() {
        artist: &artist,
        album: &album,
        raw_title: "Pink Moon",
        length: 130.5,
        track: 1,
    })
    .await?;
    let http = fake_listenbrainz();

    listenbrainz::scrobble(&song, &user, 100).await;

    assert_eq!(
        submitted(&http),
        json!({
            "listen_type": "single",
            "payload": [{
                "track_metadata": {
                    "artist_name": "Nick Drake",
                    "track_name": "Pink Moon",
                    "additional_info": {
                        "duration_ms": 130_500,
                        "tracknumber": 1,
                        "media_player": "Koel",
                        "submission_client": "Koel",
                    },
                    "release_name": "Pink Moon",
                },
                "listened_at": 100,
            }],
        })
    );
    Ok(())
}

#[laravel::test(app = configured)]
async fn scrobble_omits_unknown_album(_app: Application) -> laravel::Result<()> {
    let user = listenbrainz_user().await?;
    let album = create!(Album::factory() { raw_name: Album::UNKNOWN_NAME }).await?;
    let song = create!(Song::factory() { album: &album }).await?;
    let http = fake_listenbrainz();

    listenbrainz::scrobble(&song, &user, 100).await;

    let metadata = &submitted(&http)["payload"][0]["track_metadata"];
    assert!(metadata.get("release_name").is_none(), "{metadata}");
    Ok(())
}

#[laravel::test(app = configured)]
async fn scrobble_submits_musicbrainz_identifiers(_app: Application) -> laravel::Result<()> {
    let user = listenbrainz_user().await?;
    let song = song_with_mbids(
        Some("e3c3d3ee-3333-4ccc-8ddd-2f2f2f2f2f2f"),
        Some("d2b2c2dd-2222-4bbb-8ccc-1e1e1e1e1e1e"),
        Some("c1a1b1cc-1111-4aaa-8bbb-0d0d0d0d0d0d"),
    )
    .await?;
    let http = fake_listenbrainz();

    listenbrainz::scrobble(&song, &user, 100).await;

    let info = &submitted(&http)["payload"][0]["track_metadata"]["additional_info"];
    assert_eq!(info["recording_mbid"], "e3c3d3ee-3333-4ccc-8ddd-2f2f2f2f2f2f");
    assert_eq!(info["release_mbid"], "d2b2c2dd-2222-4bbb-8ccc-1e1e1e1e1e1e");
    assert_eq!(info["artist_mbids"], json!(["c1a1b1cc-1111-4aaa-8bbb-0d0d0d0d0d0d"]));
    Ok(())
}

#[laravel::test(app = configured)]
async fn scrobble_omits_missing_musicbrainz_identifiers(_app: Application) -> laravel::Result<()> {
    let user = listenbrainz_user().await?;
    let song = song_with_mbids(None, None, None).await?;
    let http = fake_listenbrainz();

    listenbrainz::scrobble(&song, &user, 100).await;

    let info = &submitted(&http)["payload"][0]["track_metadata"]["additional_info"];
    for key in ["recording_mbid", "release_mbid", "artist_mbids"] {
        assert!(info.get(key).is_none(), "{key}: {info}");
    }
    Ok(())
}

#[laravel::test(app = configured)]
async fn scrobble_submits_whichever_musicbrainz_identifiers_are_known(_app: Application) -> laravel::Result<()> {
    let user = listenbrainz_user().await?;
    // An empty MBID is as good as none, as PHP's array_filter drops it.
    let song = song_with_mbids(Some("e3c3d3ee-3333-4ccc-8ddd-2f2f2f2f2f2f"), Some(""), None).await?;
    let http = fake_listenbrainz();

    listenbrainz::scrobble(&song, &user, 100).await;

    let info = &submitted(&http)["payload"][0]["track_metadata"]["additional_info"];
    assert_eq!(info["recording_mbid"], "e3c3d3ee-3333-4ccc-8ddd-2f2f2f2f2f2f");
    assert!(info.get("release_mbid").is_none(), "{info}");
    assert!(info.get("artist_mbids").is_none(), "{info}");
    Ok(())
}

#[laravel::test(app = configured)]
async fn scrobble_leaves_out_a_zero_length_and_track(_app: Application) -> laravel::Result<()> {
    let user = listenbrainz_user().await?;
    let song = create!(Song::factory() { length: 0.0, track: 0 }).await?;
    let http = fake_listenbrainz();

    listenbrainz::scrobble(&song, &user, 100).await;

    let info = &submitted(&http)["payload"][0]["track_metadata"]["additional_info"];
    assert_eq!(*info, json!({ "media_player": "Koel", "submission_client": "Koel" }));
    Ok(())
}

#[laravel::test(app = configured)]
async fn update_now_playing_omits_timestamp(_app: Application) -> laravel::Result<()> {
    let user = listenbrainz_user().await?;
    let song = Song::factory().create().await?;
    let http = fake_listenbrainz();

    listenbrainz::update_now_playing(&song, &user).await;

    let body = submitted(&http);
    assert_eq!(body["listen_type"], "playing_now");
    assert!(body["payload"][0].get("listened_at").is_none(), "{body}");
    Ok(())
}

#[laravel::test(app = configured)]
async fn a_failed_submission_is_swallowed(_app: Application) -> laravel::Result<()> {
    let user = listenbrainz_user().await?;
    let song = Song::factory().create().await?;
    let _http = client::fake()
        .with("api.listenbrainz.org/*", client::response().status(500))
        .prevent_stray_requests();

    listenbrainz::scrobble(&song, &user, 100).await;
    Ok(())
}

fn custom_endpoint() -> Application {
    app::testing::configure()
        .with_env("LISTENBRAINZ_API_ENDPOINT", "https://listens.example.test/base")
        .create()
}

#[laravel::test(app = custom_endpoint)]
async fn requests_go_under_the_configured_endpoint(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("listens.example.test/*", client::response().json(json!({ "valid": true })))
        .prevent_stray_requests();

    assert!(listenbrainz::validate_token("good_token").await);

    let [request] = http.sent().try_into().unwrap();
    // Saloon joins the endpoint to the base URL, keeping its path.
    assert_eq!(sent_path(&request), "https://listens.example.test/base/1/validate-token");
    assert_eq!(request.method().as_str(), "GET");
    assert_eq!(request.header("authorization"), Some("Token good_token"));
    assert_eq!(request.header("accept"), Some("application/json"));
    Ok(())
}

#[laravel::test(app = configured)]
async fn validate_token(_app: Application) -> laravel::Result<()> {
    let _http = fake_validation(client::response().json(json!({ "valid": true })));

    assert!(listenbrainz::validate_token("good_token").await);
    Ok(())
}

#[laravel::test(app = configured)]
async fn invalid_token_is_rejected(_app: Application) -> laravel::Result<()> {
    let _http = fake_validation(client::response().json(json!({ "valid": false })));

    assert!(!listenbrainz::validate_token("bad_token").await);
    Ok(())
}

#[laravel::test(app = configured)]
async fn unreachable_service_does_not_validate_token(_app: Application) -> laravel::Result<()> {
    let _http = fake_validation(client::response().json(json!([])).status(500));

    assert!(!listenbrainz::validate_token("any_token").await);
    Ok(())
}

#[laravel::test(app = configured)]
async fn is_connected(_app: Application) -> laravel::Result<()> {
    assert!(listenbrainz::is_connected(&listenbrainz_user().await?));
    assert!(!listenbrainz::is_connected(&User::factory().create().await?));
    Ok(())
}

#[laravel::test(app = configured)]
async fn set_user_token(_app: Application) -> laravel::Result<()> {
    let mut user = User::factory().create().await?;

    listenbrainz::set_user_token(&mut user, Some("my_token")).await?;
    assert_eq!(stored_token(&user).await?.as_deref(), Some("my_token"));
    // Encrypted in the column, as PHP keeps it.
    let column = User::find_or_fail(user.id).await?.preferences.unwrap();
    assert!(!column.contains("my_token"), "{column}");

    listenbrainz::set_user_token(&mut user, None).await?;
    assert_eq!(stored_token(&user).await?, None);
    Ok(())
}

// ListenBrainzTest

#[laravel::test(app = configured)]
async fn set_token(app: Application) -> laravel::Result<()> {
    let http = fake_validation(client::response().json(json!({ "valid": true })));
    let user = User::factory().create().await?;

    app.post("/api/listenbrainz/token")
        .token(token(&user).await?)
        .json(json!({ "token": " my_token " }))
        .await
        .assert_no_content();

    // Trimmed, as PHP's TrimStrings does, before ListenBrainz checks it.
    assert_eq!(stored_token(&user).await?.as_deref(), Some("my_token"));
    let [request] = http.sent().try_into().unwrap();
    assert_eq!(request.header("authorization"), Some("Token my_token"));
    Ok(())
}

#[laravel::test(app = configured)]
async fn token_rejected_by_listenbrainz_is_not_stored(app: Application) -> laravel::Result<()> {
    let _http = fake_validation(client::response().json(json!({ "valid": false })));
    let user = User::factory().create().await?;

    app.post("/api/listenbrainz/token")
        .token(token(&user).await?)
        .json(json!({ "token": "bad_token" }))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "Invalid ListenBrainz token.",
            "errors": { "token": ["Invalid ListenBrainz token."] },
        }));

    assert_eq!(stored_token(&user).await?, None);
    Ok(())
}

#[laravel::test(app = configured)]
async fn token_is_required(app: Application) -> laravel::Result<()> {
    let http = fake_validation(client::response().json(json!({ "valid": true })));

    app.post("/api/listenbrainz/token")
        .token(token(&User::factory().create().await?).await?)
        .json(json!({ "token": "  " }))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The token field is required.",
            "errors": { "token": ["The token field is required."] },
        }));

    assert!(http.sent().is_empty());
    Ok(())
}

#[laravel::test(app = configured)]
async fn non_string_token_is_rejected_without_calling_listenbrainz(app: Application) -> laravel::Result<()> {
    let http = fake_validation(client::response().json(json!({ "valid": true })));

    app.post("/api/listenbrainz/token")
        .token(token(&User::factory().create().await?).await?)
        .json(json!({ "token": ["not", "a", "string"] }))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The token must be a string.",
            "errors": { "token": ["The token must be a string."] },
        }));

    assert!(http.sent().is_empty());
    Ok(())
}

#[laravel::test(app = configured)]
async fn disconnect(app: Application) -> laravel::Result<()> {
    let user = listenbrainz_user().await?;

    app.delete("/api/listenbrainz/token")
        .token(token(&user).await?)
        .await
        .assert_no_content();

    assert_eq!(stored_token(&user).await?, None);
    Ok(())
}

#[laravel::test(app = configured)]
async fn unauthenticated_requests_are_rejected(app: Application) -> laravel::Result<()> {
    app.post("/api/listenbrainz/token")
        .json(json!({ "token": "my_token" }))
        .header("accept", "application/json")
        .await
        .assert_unauthorized();
    app.delete("/api/listenbrainz/token")
        .header("accept", "application/json")
        .await
        .assert_unauthorized();
    Ok(())
}

// ScrobbleTest

async fn post_scrobble(app: &Application, user: &User, song: &str, body: Value) -> laravel::Result<TestResponse> {
    Ok(app
        .post(format!("/api/songs/{song}/scrobble"))
        .token(token(user).await?)
        .header("accept", "application/json")
        .json(body)
        .await)
}

#[laravel::test(app = configured)]
async fn lastfm_scrobble(app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    // The factory connects the user to Last.fm.
    let user = User::factory().create().await?;
    let song = Song::factory().create().await?;

    post_scrobble(&app, &user, &song.id.to_string(), json!({ "timestamp": 100 }))
        .await?
        .assert_no_content();

    queue.assert_pushed_times::<Scrobble>(1);
    queue.assert_pushed_where::<Scrobble>(|job| {
        job.user_id == user.id && job.song_id == song.id && job.timestamp == 100
    });
    Ok(())
}

#[laravel::test(app = configured)]
async fn listenbrainz_scrobble(app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let user = listenbrainz_user().await?;
    let song = Song::factory().create().await?;

    // A timestamp sent as text, with a fraction PHP's `int` parameter drops.
    post_scrobble(&app, &user, &song.id.to_string(), json!({ "timestamp": "100.9" }))
        .await?
        .assert_no_content();

    queue.assert_pushed_where::<Scrobble>(|job| {
        job.user_id == user.id && job.song_id == song.id && job.timestamp == 100
    });
    Ok(())
}

#[laravel::test(app = configured)]
async fn no_scrobble_without_a_connected_service(app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let user = create_user(None, None).await?;
    let song = Song::factory().create().await?;

    post_scrobble(&app, &user, &song.id.to_string(), json!({ "timestamp": 100 }))
        .await?
        .assert_no_content();

    queue.assert_not_pushed::<Scrobble>();
    Ok(())
}

#[laravel::test(app = configured)]
async fn no_scrobble_for_unknown_artist(app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let user = listenbrainz_user().await?;
    let artist = create!(Artist::factory() { raw_name: Artist::UNKNOWN_NAME }).await?;
    let song = create!(Song::factory() { artist: &artist }).await?;

    post_scrobble(&app, &user, &song.id.to_string(), json!({ "timestamp": 100 }))
        .await?
        .assert_no_content();

    queue.assert_not_pushed::<Scrobble>();
    Ok(())
}

#[laravel::test(app = configured)]
async fn no_scrobble_for_podcast_episode(app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let user = listenbrainz_user().await?;
    let episode = Song::factory().as_episode().create().await?;

    post_scrobble(&app, &user, &episode.id.to_string(), json!({ "timestamp": 100 }))
        .await?
        .assert_no_content();

    queue.assert_not_pushed::<Scrobble>();
    Ok(())
}

#[laravel::test(app = configured)]
async fn scrobble_validates_the_timestamp(app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let user = listenbrainz_user().await?;
    let song = Song::factory().create().await?.id.to_string();

    post_scrobble(&app, &user, &song, json!({}))
        .await?
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The timestamp field is required.",
            "errors": { "timestamp": ["The timestamp field is required."] },
        }));
    post_scrobble(&app, &user, &song, json!({ "timestamp": "yesterday" }))
        .await?
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The timestamp must be a number.",
            "errors": { "timestamp": ["The timestamp must be a number."] },
        }));

    queue.assert_not_pushed::<Scrobble>();
    Ok(())
}

#[laravel::test(app = configured)]
async fn scrobbling_an_unknown_song_is_a_404_before_validation(app: Application) -> laravel::Result<()> {
    let user = listenbrainz_user().await?;

    post_scrobble(&app, &user, "00000000-0000-0000-0000-000000000000", json!({}))
        .await?
        .assert_not_found()
        .assert_exact_json(json!({
            "message": "No query results for model [App\\Models\\Song] 00000000-0000-0000-0000-000000000000",
        }));
    Ok(())
}

#[laravel::test(app = configured)]
async fn a_song_id_that_is_not_a_uuid_goes_to_php(app: Application) -> laravel::Result<()> {
    // PHP's route matches only lowercase UUIDs, so PHP answers these, before authentication; the
    // proxy finds nothing listening on KOEL_LEGACY_URL here.
    for id in ["nope", "00000000-0000-0000-0000-00000000000A"] {
        app.post(format!("/api/songs/{id}/scrobble"))
            .header("accept", "application/json")
            .json(json!({ "timestamp": 100 }))
            .await
            .assert_status(502);
    }
    Ok(())
}

#[laravel::test(app = configured)]
async fn refuse_to_scrobble_someone_elses_private_song(app: Application) -> laravel::Result<()> {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
    let queue = queue::fake();
    let song = Song::factory().private().create().await?;

    post_scrobble(&app, &User::factory().create().await?, &song.id.to_string(), json!({ "timestamp": 100 }))
        .await?
        .assert_forbidden()
        .assert_exact_json(json!({ "message": "This action is unauthorized." }));

    queue.assert_not_pushed::<Scrobble>();
    Ok(())
}

// ScrobbleServiceTest

#[laravel::test(app = configured)]
async fn scrobbles_to_every_connected_service(_app: Application) -> laravel::Result<()> {
    let user = create_user(Some("session"), Some("my_token")).await?;
    let http = fake_listenbrainz();

    scrobble_service::scrobble(&Song::factory().create().await?, &user, 100).await;

    assert_eq!(reached(&http), (true, true));
    assert_eq!(submitted(&http)["payload"][0]["listened_at"], 100);
    Ok(())
}

#[laravel::test(app = configured)]
async fn skips_disconnected_services(_app: Application) -> laravel::Result<()> {
    let user = create_user(None, Some("my_token")).await?;
    let http = fake_listenbrainz();

    scrobble_service::scrobble(&Song::factory().create().await?, &user, 100).await;

    assert_eq!(reached(&http), (false, true));
    Ok(())
}

#[laravel::test(app = configured)]
async fn updates_now_playing_on_connected_services_only(_app: Application) -> laravel::Result<()> {
    let user = create_user(Some("session"), None).await?;
    let http = fake_listenbrainz();

    scrobble_service::update_now_playing(&Song::factory().create().await?, &user).await;

    assert_eq!(reached(&http), (true, false));
    Ok(())
}

#[laravel::test(app = configured)]
async fn has_connected_scrobbler(_app: Application) -> laravel::Result<()> {
    assert!(scrobble_service::has_connected_scrobbler(&create_user(None, Some("my_token")).await?));
    assert!(scrobble_service::has_connected_scrobbler(&create_user(Some("session"), None).await?));
    assert!(!scrobble_service::has_connected_scrobbler(&create_user(None, None).await?));
    Ok(())
}

fn without_lastfm_secret() -> Application {
    app::testing::configure()
        .with_envs([("LASTFM_API_KEY", "foo"), ("LASTFM_API_SECRET", "")])
        .create()
}

#[laravel::test(app = without_lastfm_secret)]
async fn lastfm_counts_as_connected_only_when_configured(_app: Application) -> laravel::Result<()> {
    assert!(!scrobble_service::has_connected_scrobbler(&create_user(Some("session"), None).await?));
    Ok(())
}

// ScrobbleJobTest

#[laravel::test(app = configured)]
async fn handle(_app: Application) -> laravel::Result<()> {
    let user = listenbrainz_user().await?;
    let song = Song::factory().create().await?;
    let http = fake_listenbrainz();

    Scrobble {
        user_id: user.id,
        song_id: song.id.clone(),
        timestamp: 100,
    }
    .dispatch_sync()
    .await?;

    assert_eq!(submitted(&http)["payload"][0]["listened_at"], 100);
    Ok(())
}
