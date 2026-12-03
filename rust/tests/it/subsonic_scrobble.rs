//! Port of tests/Feature/Subsonic/ScrobbleTest.php,
//! tests/Feature/KoelPlus/Subsonic/ScrobbleTest.php, tests/Feature/Subsonic/GetPlayQueueTest.php
//! and tests/Feature/Subsonic/SavePlayQueueTest.php. PHP's tests run with Last.fm configured
//! (phpunit.xml), so the factory's session key connects the user and every scrobbleable song
//! dispatches a job; `configured` reproduces that here.

use std::sync::Arc;

use app::config::queue::RUST_QUEUE;
use app::enums::Edition;
use app::events::PlaybackStarted;
use app::jobs::Scrobble;
use app::models::{Interaction, JsonText, QueueState, Song, User, UserPreferences};
use app::services::license::LicenseStatus;

use laravel::db::{self, col};
use laravel::queue;
use laravel::event;
use laravel::http::client;
use laravel::model::{create, update};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

fn configured() -> Application {
    app::testing::configure()
        .with_envs([("LASTFM_API_KEY", "foo"), ("LASTFM_API_SECRET", "bar")])
        .create()
}

async fn get(app: &Application, endpoint: &str, user: &User, query: &str) -> laravel::Result<TestResponse> {
    let key = user.subsonic_api_key.as_deref().expect("new users get a key");
    Ok(app.get(format!("/rest/{endpoint}.view?f=json&apiKey={key}&{query}")).await)
}

fn payload(response: &TestResponse) -> Value {
    response.assert_ok();
    response.json()["subsonic-response"].clone()
}

fn assert_ok(response: &TestResponse) -> Value {
    let payload = payload(response);
    assert_eq!(payload["status"], "ok", "{payload}");
    payload
}

fn assert_error_code(response: &TestResponse, code: u16) {
    let payload = payload(response);
    assert_eq!(payload["status"], "failed", "{payload}");
    assert_eq!(payload["error"]["code"], code, "{payload}");
}

async fn interaction_of(song: &Song, user: &User) -> laravel::Result<Option<Interaction>> {
    Interaction::query()
        .filter(Interaction::user_id.eq(user.id))
        .filter(Interaction::song_id.eq(song.id.clone()))
        .first()
        .await
}

async fn state_of(user: &User) -> laravel::Result<Option<QueueState>> {
    QueueState::query().filter(QueueState::user_id.eq(user.id)).first().await
}

// ScrobbleTest

#[laravel::test(app = configured)]
async fn records_play_count_for_each_song(app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    // The factory connects the user to Last.fm, so PHP's test sees the job dispatched per song.
    let user = User::factory().create().await?;
    let songs = Song::factory().count(2).create().await?;
    let ids = songs.iter().map(|song| format!("id={}", song.id)).collect::<Vec<_>>().join("&");

    get(&app, "scrobble", &user, &ids).await?.assert_ok();

    for song in &songs {
        let interaction = interaction_of(song, &user).await?.expect("an interaction");
        assert_eq!(interaction.play_count, 1);
    }
    queue.assert_pushed_times::<Scrobble>(2);
    Ok(())
}

#[laravel::test(app = configured)]
async fn scrobble_to_connected_services_at_the_given_time(app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let user = User::factory().create().await?;
    let song = Song::factory().create().await?;

    get(&app, "scrobble", &user, &format!("id={}&time=1700000000123", song.id)).await?.assert_ok();

    queue.assert_pushed_where::<Scrobble>(|job| {
        job.user_id == user.id && job.song_id == song.id && job.timestamp == 1_700_000_000
    });
    Ok(())
}

#[laravel::test(app = configured)]
async fn announce_now_playing_without_submission(app: Application) -> laravel::Result<()> {
    let events = event::fake().only::<PlaybackStarted>();
    let queue = queue::fake();
    let user = User::factory().create().await?;
    let song = Song::factory().create().await?;

    get(&app, "scrobble", &user, &format!("id={}&submission=false", song.id)).await?;

    events.assert_dispatched_where::<PlaybackStarted>(|event| event.song.id == song.id);
    // `submission` false answers before any play count or scrobble.
    assert!(interaction_of(&song, &user).await?.is_none());
    queue.assert_not_pushed::<Scrobble>();
    Ok(())
}

#[laravel::test(app = configured)]
async fn submission_false_skips_play_count(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = Song::factory().create().await?;

    get(&app, "scrobble", &user, &format!("id={}&submission=false", song.id)).await?.assert_ok();

    assert!(interaction_of(&song, &user).await?.is_none());
    Ok(())
}

#[laravel::test(app = configured)]
async fn missing_id_returns_code_10(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    assert_error_code(&get(&app, "scrobble", &user, "").await?, 10);
    Ok(())
}

// KoelPlus/Subsonic/ScrobbleTest

#[laravel::test(app = configured)]
async fn silently_skips_unaccessible_songs(app: Application) -> laravel::Result<()> {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
    let queue = queue::fake();

    let owner = user_with_public_media(false).await?;
    let requester = user_with_public_media(false).await?;

    let foreign_song = create!(Song::factory() { owner_id: owner.id }).await?;
    let own_song = create!(Song::factory() { owner_id: requester.id }).await?;

    get(&app, "scrobble", &requester, &format!("id={}&id={}", foreign_song.id, own_song.id))
        .await?
        .assert_ok();

    assert!(interaction_of(&foreign_song, &requester).await?.is_none());
    assert_eq!(interaction_of(&own_song, &requester).await?.expect("an interaction").play_count, 1);
    // Only the accessible song scrobbles.
    queue.assert_pushed_times::<Scrobble>(1);
    queue.assert_pushed_where::<Scrobble>(|job| job.song_id == own_song.id);
    Ok(())
}

async fn user_with_public_media(include: bool) -> laravel::Result<User> {
    // The factory connects the user to Last.fm; only `includePublicMedia` changes.
    let mut user = User::factory().create().await?;
    let preferences = UserPreferences::from_column(user.preferences.as_deref())?
        .set("include_public_media", json!(include))?
        .to_column()?;
    update!(user { preferences }).await?;
    Ok(user)
}

// The queued job: with a queue other than sync, the request queues it on `koel-rust` and the worker
// runs it, making the same scrobble PHP's sync dispatcher would have made inline.

fn on_database_queue() -> Application {
    // `should_queue` needs a broadcaster that isn't `null` or `log`, as PHP's `Dispatcher` does;
    // the test app defaults to `null`. Nothing is published — `PlaybackStarted` doesn't broadcast —
    // so the Reverb settings only have to be valid for the boot check, and the port stays closed
    // (nothing listens on discard) so the test never touches a server the environment must run.
    app::testing::configure()
        .with_envs([
            ("QUEUE_CONNECTION", "database"),
            ("BROADCAST_CONNECTION", "reverb"),
            ("REVERB_APP_ID", "koel"),
            ("REVERB_APP_KEY", "koel-reverb-key"),
            ("REVERB_APP_SECRET", "koel-reverb-secret"),
            ("REVERB_HOST", "127.0.0.1"),
            ("REVERB_PORT", "9"),
            ("REVERB_SCHEME", "http"),
            ("LASTFM_API_KEY", "foo"),
            ("LASTFM_API_SECRET", "bar"),
        ])
        .create()
}

#[laravel::test(app = on_database_queue)]
async fn a_queued_scrobble_waits_on_koel_rust_and_the_worker_makes_the_same_listen(
    app: Application,
) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = Song::factory().create().await?;
    let http = client::fake()
        .with("ws.audioscrobbler.com/*", client::response().status(200))
        .prevent_stray_requests();

    get(&app, "scrobble", &user, &format!("id={}&time=1700000000123", song.id)).await?.assert_ok();

    // The interaction row is the request's own work, as PHP's is.
    assert_eq!(interaction_of(&song, &user).await?.expect("an interaction").play_count, 1);

    let (queue, payload): (String, String) = db::table("jobs")
        .select(["queue", "payload"])
        .filter(col("payload").like("%koel.scrobble%"))
        .first()
        .await?
        .expect("the job waits");
    assert_eq!(queue, RUST_QUEUE, "never PHP's `default` queue");
    assert!(payload.contains("koel.scrobble"), "{payload}");
    assert!(payload.contains(&song.id.to_string()), "{payload}");
    assert!(payload.contains("1700000000"), "{payload}");

    app.command("queue:work database --stop-when-empty").await.assert_successful();
    // The worker scrobbled the saved listen, at the second the request's `time` named.
    let sent: Vec<String> = http
        .sent()
        .iter()
        .filter(|request| request.url().contains("audioscrobbler"))
        .map(|request| request.data().to_string())
        .collect();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].contains("1700000000"), "{}", sent[0]);
    Ok(())
}

// GetPlayQueueTest

#[laravel::test(app = configured)]
async fn returns_saved_queue_for_user(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let songs = Song::factory().count(2).create().await?;

    create!(QueueState::factory() {
        user: &user,
        song_ids: JsonText(json!([songs[0].id.to_string(), songs[1].id.to_string()])),
        current_song_id: Some(songs[0].id.clone()),
        playback_position: 42, // seconds
        changed_by: Some("Feishin".to_owned()),
    })
    .await?;

    let queue = assert_ok(&get(&app, "getPlayQueue", &user, "").await?)["playQueue"].clone();
    assert_eq!(queue["username"], json!(user.email));
    assert_eq!(queue["changedBy"], json!("Feishin"));
    assert_eq!(queue["current"], json!(songs[0].id.to_string()));
    assert_eq!(queue["position"], json!(42_000));
    assert_eq!(queue["changed"].as_str().map(str::len), Some(25), "{queue}");
    let entries = queue["entry"].as_array().expect("entries");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["id"], json!(songs[0].id.to_string()));
    assert_eq!(entries[1]["id"], json!(songs[1].id.to_string()));
    Ok(())
}

#[laravel::test(app = configured)]
async fn point_current_at_the_first_entry_when_nothing_has_played_yet(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let songs = Song::factory().count(2).create().await?;

    create!(QueueState::factory() {
        user: &user,
        song_ids: JsonText(json!([songs[0].id.to_string(), songs[1].id.to_string()])),
    })
    .await?;

    let queue = assert_ok(&get(&app, "getPlayQueue", &user, "").await?)["playQueue"].clone();
    assert_eq!(queue["current"], json!(songs[0].id.to_string()));
    Ok(())
}

#[laravel::test(app = configured)]
async fn returns_empty_response_when_no_queue_saved(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let payload = assert_ok(&get(&app, "getPlayQueue", &user, "").await?);
    assert!(payload.get("playQueue").is_none(), "{payload}");
    Ok(())
}

#[laravel::test(app = configured)]
async fn falls_back_to_koel_when_changed_by_missing(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = Song::factory().create().await?;

    create!(QueueState::factory() {
        user: &user,
        song_ids: JsonText(json!([song.id.to_string()])),
        current_song_id: Some(song.id.clone()),
        playback_position: 0,
    })
    .await?;

    let queue = assert_ok(&get(&app, "getPlayQueue", &user, "").await?)["playQueue"].clone();
    assert_eq!(queue["changedBy"], json!("koel"));
    Ok(())
}

// SavePlayQueueTest

#[laravel::test(app = configured)]
async fn saves_queue_with_current_song_and_position(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let songs = Song::factory().count(3).create().await?;
    let query = [
        songs.iter().map(|song| format!("id={}", song.id)).collect::<Vec<_>>().join("&"),
        format!("current={}", songs[1].id),
        "position=12345".to_owned(), // ms
        "c=Feishin".to_owned(),
    ]
    .join("&");

    assert_ok(&get(&app, "savePlayQueue", &user, &query).await?);

    let state = state_of(&user).await?.expect("a queue state");
    assert_eq!(*state.song_ids, json!(songs.iter().map(|song| song.id.to_string()).collect::<Vec<_>>()));
    assert_eq!(state.current_song_id.as_ref().map(|id| id.to_string()), Some(songs[1].id.to_string()));
    assert_eq!(state.playback_position, 12); // ms → s
    assert_eq!(state.changed_by.as_deref(), Some("Feishin"));
    Ok(())
}

#[laravel::test(app = configured)]
async fn empty_params_clear_the_queue(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    create!(QueueState::factory() {
        user: &user,
        song_ids: JsonText(json!(["old-1", "old-2"])),
        playback_position: 30,
    })
    .await?;

    assert_ok(&get(&app, "savePlayQueue", &user, "").await?);

    let state = state_of(&user).await?.expect("a queue state");
    assert_eq!(*state.song_ids, json!([]));
    assert_eq!(state.current_song_id, None);
    assert_eq!(state.playback_position, 0);
    Ok(())
}
