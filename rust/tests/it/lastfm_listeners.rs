//! Port of tests/Unit/Listeners/LoveTrackOnLastFmTest.php, UnloveMultipleTracksOnLastfmTest.php
//! and UpdateNowPlayingTest.php (plus the love counterpart PHP has no test for), and the routes
//! that fire their events: each sends the request PHP sends for the same user and song, from
//! fixtures/lastfm/php-answers.json, and nothing for a user without Last.fm or a song Last.fm
//! doesn't know.
//!
//! PHP registers each of these listeners twice (EventServiceProvider and event discovery, see
//! `php artisan event:list`), so it sends every request twice; Rust sends it once.

use app::config::queue::RUST_QUEUE;
use app::events::{MultipleSongsLiked, MultipleSongsUnliked, PlaybackStarted, SongFavoriteToggled};
use app::listeners::{
    love_multiple_tracks_on_lastfm, love_track_on_lastfm, unlove_multiple_tracks_on_lastfm, update_now_playing,
};
use app::models::{Album, Artist, Organization, Song, User, UserPreferences};
use app::services::token_manager;
use laravel::db;
use laravel::event::Queued;
use laravel::http::client;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const LASTFM: &str = "https://ws.audioscrobbler.com/2.0/";
const LISTENBRAINZ: &str = "https://api.listenbrainz.org/1/submit-listens";

/// The Last.fm keys php-answers.json's requests are signed with.
fn with_lastfm() -> Application {
    app::testing::configure()
        .with_envs([("LASTFM_API_KEY", "key"), ("LASTFM_API_SECRET", "secret")])
        .create()
}

/// The body of PHP's request `name` in php-answers.json (all of them POST to [`LASTFM`]).
fn php_body(name: &str) -> String {
    let answers: Value = serde_json::from_str(include_str!("../fixtures/lastfm/php-answers.json")).unwrap();
    let request = &answers["requests"][name];
    assert_eq!(request["method"], "POST");
    assert_eq!(request["uri"], LASTFM);

    request["body"].as_str().unwrap().to_owned()
}

/// A user with the Last.fm session key php-answers.json uses (`None`: not connected), and a
/// ListenBrainz token.
async fn make_user(session_key: Option<&str>, listenbrainz_token: Option<&str>) -> laravel::Result<User> {
    let preferences = UserPreferences::default()
        .set("lastfm_session_key", json!(session_key))?
        .set("listenbrainz_token", json!(listenbrainz_token))?
        .to_column()?;

    create!(User {
        organization_id: Organization::default_organization().await?.id,
        name: "Last.fm User",
        email: format!("{}@koel.test", laravel::str::random(12)),
        password: "secret-password",
        preferences: preferences,
    })
    .await
}

fn connected() -> impl Future<Output = laravel::Result<User>> {
    make_user(Some("my_key"), None)
}

/// "Glósóli & more" by `artist` on "Takk...", 225.123 seconds long: php-answers.json's song when
/// the artist is Sigur Rós.
async fn make_song(owner: &User, artist: &str) -> laravel::Result<Song> {
    let artist = create!(Artist {
        user_id: owner.id,
        raw_name: artist
    })
    .await?;
    let album = create!(Album {
        user_id: owner.id,
        artist: &artist,
        artist_name: artist.name(),
        raw_name: "Takk...",
    })
    .await?;

    create!(Song {
        owner_id: owner.id,
        artist_id: artist.id.clone(),
        artist_name: artist.name(),
        album_id: album.id.clone(),
        album_name: album.name(),
        raw_title: "Glósóli & more",
        length: 225.123,
        raw_lyrics: "",
        path: format!("/music/{}.mp3", laravel::str::random(8)),
        mtime: 1_i64,
        is_public: true,
    })
    .await
}

async fn sigur_ros(owner: &User) -> laravel::Result<Song> {
    make_song(owner, "Sigur Rós").await
}

fn fake() -> client::HttpFake {
    client::fake()
        .with("ws.audioscrobbler.com/*", client::response().status(200))
        .with("api.listenbrainz.org/*", client::response().status(200))
        .prevent_stray_requests()
}

/// The bodies of the requests sent to `url`, each checked to be a form POST.
fn lastfm_bodies(http: &client::HttpFake) -> Vec<String> {
    http.sent()
        .into_iter()
        .filter(|request| request.url().starts_with(LASTFM))
        .map(|request| {
            assert_eq!(request.method().as_str(), "POST");
            assert_eq!(request.url(), LASTFM);
            assert_eq!(request.header("content-type"), Some("application/x-www-form-urlencoded"));
            String::from_utf8_lossy(request.body()).into_owned()
        })
        .collect()
}

async fn send(app: &Application, method: &str, path: &str, body: Value, user: &User) -> laravel::Result<TestResponse> {
    let token = token_manager::create_token(user, &["*"]).await?.plain_text_token;
    let request = match method {
        "POST" => app.post(path),
        "DELETE" => app.delete(path),
        _ => unreachable!(),
    };

    Ok(request.token(token).json(body).await)
}

// tests/Unit/Listeners/LoveTrackOnLastFmTest.php, through `POST api/favorites/toggle`

#[laravel::test(app = with_lastfm)]
async fn favoriting_loves_and_undoing_unloves_the_track(app: Application) -> laravel::Result<()> {
    let user = connected().await?;
    let song = sigur_ros(&user).await?;
    let body = json!({ "type": "playable", "id": song.id.to_string() });

    let http = fake();
    send(&app, "POST", "/api/favorites/toggle", body.clone(), &user)
        .await?
        .assert_created();
    assert_eq!(lastfm_bodies(&http), [php_body("love")]);

    let http = fake();
    send(&app, "POST", "/api/favorites/toggle", body, &user)
        .await?
        .assert_no_content();
    assert_eq!(lastfm_bodies(&http), [php_body("unlove")]);

    // The deprecated route fires the same event.
    let http = fake();
    send(&app, "POST", "/api/interaction/like", json!({ "song": song.id.to_string() }), &user)
        .await?
        .assert_created();
    assert_eq!(lastfm_bodies(&http), [php_body("love")]);

    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn favoriting_sends_nothing_without_lastfm_or_for_an_unknown_artist(app: Application) -> laravel::Result<()> {
    let http = fake();
    let disconnected = make_user(None, Some("my_token")).await?;
    let song = sigur_ros(&disconnected).await?;
    send(&app, "POST", "/api/favorites/toggle", json!({ "type": "playable", "id": song.id.to_string() }), &disconnected)
        .await?
        .assert_created();

    let user = connected().await?;
    let unknown = make_song(&user, Artist::UNKNOWN_NAME).await?;
    send(&app, "POST", "/api/favorites/toggle", json!({ "type": "playable", "id": unknown.id.to_string() }), &user)
        .await?
        .assert_created();

    let episode = Song::factory().as_episode().create().await?;
    app.job(Queued::<love_track_on_lastfm>::new(SongFavoriteToggled {
        song: episode,
        favorite: true,
        user,
    }))
    .await
    .assert_succeeded();

    assert!(http.sent().is_empty());
    Ok(())
}

// UnloveMultipleTracksOnLastfmTest.php and its love counterpart, through `POST`/`DELETE api/favorites`

#[laravel::test(app = with_lastfm)]
async fn batch_favoriting_loves_and_undoing_unloves_each_track(app: Application) -> laravel::Result<()> {
    let user = connected().await?;
    let songs = [sigur_ros(&user).await?, sigur_ros(&user).await?];
    let body = json!({ "type": "playable", "ids": [songs[0].id.to_string(), songs[1].id.to_string()] });

    let http = fake();
    send(&app, "POST", "/api/favorites", body.clone(), &user)
        .await?
        .assert_no_content();
    assert_eq!(lastfm_bodies(&http), [php_body("love"), php_body("love")]);

    let http = fake();
    send(&app, "DELETE", "/api/favorites", body, &user)
        .await?
        .assert_no_content();
    assert_eq!(lastfm_bodies(&http), [php_body("unlove"), php_body("unlove")]);

    // Without Last.fm, nothing.
    let http = fake();
    let disconnected = make_user(None, None).await?;
    let ids = json!({ "songs": [songs[0].id.to_string()] });
    send(&app, "POST", "/api/interaction/batch/like", ids.clone(), &disconnected)
        .await?
        .assert_no_content();
    send(&app, "POST", "/api/interaction/batch/unlike", ids, &disconnected)
        .await?
        .assert_no_content();
    assert!(http.sent().is_empty());

    Ok(())
}

/// A song Last.fm knows, an episode and a song by Unknown Artist.
async fn mixed_songs(user: &User) -> laravel::Result<(Song, Vec<Song>)> {
    let known = sigur_ros(user).await?;
    let songs = vec![
        known.clone(),
        Song::factory().as_episode().create().await?,
        make_song(user, Artist::UNKNOWN_NAME).await?,
    ];

    Ok((known, songs))
}

#[laravel::test(app = with_lastfm)]
async fn unloves_only_songs_lastfm_knows(app: Application) -> laravel::Result<()> {
    let user = connected().await?;
    let (_, songs) = mixed_songs(&user).await?;
    let http = fake();

    app.job(Queued::<unlove_multiple_tracks_on_lastfm>::new(MultipleSongsUnliked { songs, user }))
        .await
        .assert_succeeded();

    assert_eq!(lastfm_bodies(&http), [php_body("unlove")]);
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn loves_only_songs_lastfm_knows(app: Application) -> laravel::Result<()> {
    let user = connected().await?;
    let (_, songs) = mixed_songs(&user).await?;
    let http = fake();

    app.job(Queued::<love_multiple_tracks_on_lastfm>::new(MultipleSongsLiked {
        songs: songs[1..].to_vec(),
        user: user.clone(),
    }))
    .await
    .assert_succeeded();
    assert!(http.sent().is_empty(), "no song Last.fm knows");

    app.job(Queued::<love_multiple_tracks_on_lastfm>::new(MultipleSongsLiked { songs, user }))
        .await
        .assert_succeeded();
    assert_eq!(lastfm_bodies(&http), [php_body("love")]);
    Ok(())
}

// UpdateNowPlayingTest.php, through `POST api/interaction/play`

#[laravel::test(app = with_lastfm)]
async fn playing_updates_now_playing_on_every_connected_scrobbler(app: Application) -> laravel::Result<()> {
    let user = make_user(Some("my_key"), Some("my_token")).await?;
    let song = sigur_ros(&user).await?;
    let http = fake();

    send(&app, "POST", "/api/interaction/play", json!({ "song": song.id.to_string() }), &user)
        .await?
        .assert_created();

    assert_eq!(lastfm_bodies(&http), [php_body("update_now_playing")]);
    let [listen] = http
        .sent()
        .into_iter()
        .filter(|request| request.url().starts_with(LISTENBRAINZ))
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    assert_eq!(listen.method().as_str(), "POST");
    assert_eq!(listen.header("authorization"), Some("Token my_token"));
    // SubmitListensRequest's body for this song and listen type.
    assert_eq!(
        serde_json::from_slice::<Value>(listen.body())?,
        json!({
            "listen_type": "playing_now",
            "payload": [{
                "track_metadata": {
                    "artist_name": "Sigur Rós",
                    "track_name": "Glósóli & more",
                    "release_name": "Takk...",
                    "additional_info": {
                        "duration_ms": 225_123,
                        "media_player": "Koel",
                        "submission_client": "Koel",
                    },
                },
            }],
        })
    );
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn playing_sends_nothing_for_an_unknown_artist_or_without_a_scrobbler(app: Application) -> laravel::Result<()> {
    let http = fake();
    let user = make_user(Some("my_key"), Some("my_token")).await?;
    let unknown = make_song(&user, Artist::UNKNOWN_NAME).await?;
    send(&app, "POST", "/api/interaction/play", json!({ "song": unknown.id.to_string() }), &user)
        .await?
        .assert_created();

    let episode = Song::factory().as_episode().create().await?;
    app.job(Queued::<update_now_playing>::new(PlaybackStarted {
        song: episode,
        user,
    }))
    .await
    .assert_succeeded();

    let disconnected = make_user(None, None).await?;
    let song = sigur_ros(&disconnected).await?;
    send(&app, "POST", "/api/interaction/play", json!({ "song": song.id.to_string() }), &disconnected)
        .await?
        .assert_created();

    assert!(http.sent().is_empty());
    Ok(())
}

fn on_database_queue() -> Application {
    app::testing::configure()
        .with_envs([
            ("LASTFM_API_KEY", "key"),
            ("LASTFM_API_SECRET", "secret"),
            ("QUEUE_CONNECTION", "database"),
        ])
        .create()
}

/// On a real queue, the four listeners wait on the Rust queue, never PHP's `default`, and a Rust
/// worker sends PHP's requests.
#[laravel::test(app = on_database_queue)]
async fn listeners_run_on_the_rust_queue(app: Application) -> laravel::Result<()> {
    let user = connected().await?;
    let song = sigur_ros(&user).await?;
    let id = song.id.to_string();
    let http = fake();

    send(&app, "POST", "/api/favorites/toggle", json!({ "type": "playable", "id": id }), &user)
        .await?
        .assert_created();
    send(&app, "DELETE", "/api/favorites", json!({ "type": "playable", "ids": [id] }), &user)
        .await?
        .assert_no_content();
    send(&app, "POST", "/api/favorites", json!({ "type": "playable", "ids": [id] }), &user)
        .await?
        .assert_no_content();
    send(&app, "POST", "/api/interaction/play", json!({ "song": id }), &user)
        .await?
        .assert_created();

    let jobs: Vec<(String, String)> = db::table("jobs")
        .select(["queue", "payload"])
        .order_by("id")
        .get()
        .await?;
    let names = [
        "koel.love-track-on-lastfm",
        "koel.unlove-multiple-tracks-on-lastfm",
        "koel.love-multiple-tracks-on-lastfm",
        "koel.update-now-playing",
    ];
    assert_eq!(jobs.len(), names.len(), "{jobs:?}");
    for ((queue, payload), name) in jobs.iter().zip(names) {
        assert_eq!(queue, RUST_QUEUE);
        assert!(payload.contains(name), "{name}: {payload}");
    }
    assert!(http.sent().is_empty(), "nothing is sent until a worker runs the jobs");

    app.command("queue:work database --stop-when-empty")
        .await
        .assert_successful();

    assert_eq!(
        lastfm_bodies(&http),
        [php_body("love"), php_body("unlove"), php_body("love"), php_body("update_now_playing")]
    );
    app.assert_database_count("jobs", 0).await;
    Ok(())
}
