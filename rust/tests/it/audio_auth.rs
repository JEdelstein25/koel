//! PHP's `audio.auth` (`app::http::auth::AudioRequest`) on `song.play`, `radio.stream` and
//! `songs.download`: tests/Feature/SignedAudioUrlTest.php's signature cases and the token cases of
//! tests/Feature/SongPlayTest.php, on the real `song.play` (#36) and `songs.download` (#40) and a
//! stand-in route for `radio.stream` until it moves to Rust. Under Plus, `song.play` plays a private song only for its owner, so a
//! `200` shows the guard found the right user.

use std::sync::Arc;

use app::enums::Edition;
use app::http::auth::AudioRequest;
use app::models::{RadioStation, Song, User};
use app::services::license::LicenseStatus;
use app::services::streamer::audio_url_signer;
use app::services::token_manager;
use laravel::auth::{Authenticate, Authenticated};
use laravel::db;
use laravel::model::{create, update};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;

fn test_routes(route: &mut Router) {
    let acting_as = async |user: Authenticated<User>| Json(json!({ "id": user.id }));

    route.middleware(Authenticate::via::<AudioRequest>()).group(|route| {
        route.get("/radio/stream/{station}", acting_as);
    });
}

fn testing() -> Application {
    app::testing::configure()
        .with_env("APP_URL", "http://localhost")
        // No PHP: a request `song.play` hands to PHP (a transcode) gets the front door's `502`.
        .with_env("KOEL_LEGACY_URL", "http://127.0.0.1:9")
        .with_routing(|routing, _| {
            routing.web(test_routes);
        })
        .create()
}

/// The path and query of a URL the signer made under `http://localhost`.
fn relative(url: &str) -> &str {
    url.strip_prefix("http://localhost").expect("signed under APP_URL")
}

async fn get(app: &Application, url: &str) -> TestResponse {
    app.get(relative(url)).await
}

fn assert_acts_as(response: TestResponse, user: &User) {
    response.assert_ok().assert_json(json!({ "id": user.id }));
}

/// A private song of `user`'s, which only `user` may play, with Plus.
async fn private_song_of(app: &Application, user: &User) -> laravel::Result<Song> {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/songs/blank.mp3");

    create!(Song::factory().private() { owner: user, path: path }).await
}

/// `song.play` streamed the song: the guard authenticated its owner.
fn assert_plays(response: TestResponse) {
    response.assert_ok().assert_header("content-type", "audio/mpeg");
}

/// `songs.download` sent the song: the guard authenticated its owner.
fn assert_downloads(response: TestResponse) {
    response
        .assert_ok()
        .assert_header("content-disposition", "attachment; filename=blank.mp3");
}

#[laravel::test(app = testing)]
async fn play_with_signed_url(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = private_song_of(&app, &user).await?;

    let url = audio_url_signer::sign_song_play_url(&song, &user, false, &[]);
    assert_plays(get(&app, &url).await);
    // `time` (the player's position) may be added or changed...
    assert_plays(get(&app, &format!("{url}&time=42")).await);
    // A transcode passes the guard too (then 500 where there's no ffmpeg).
    let transcoded = if app::helpers::find_ffmpeg_path().is_some() { 200 } else { 500 };
    let url = audio_url_signer::sign_song_play_url(&song, &user, true, &[]);
    get(&app, &url).await.assert_status(transcoded);
    get(&app, &format!("{url}&time=42")).await.assert_status(transcoded);
    let url = audio_url_signer::sign_song_play_url(&song, &user, false, &[("0", "flac"), ("1", "alac")]);
    assert_plays(get(&app, &url).await);

    // A signed URL needs no token, and a wrong one doesn't spoil it...
    let url = audio_url_signer::sign_song_play_url(&song, &user, false, &[]);
    assert_plays(app.get(relative(&url)).token("1|nope").await);
    Ok(())
}

#[laravel::test(app = testing)]
async fn stream_radio_and_download_with_signed_urls(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = private_song_of(&app, &user).await?;
    let station = create!(RadioStation::factory() { user: &user }).await?;

    assert_downloads(get(&app, &audio_url_signer::sign_song_download_url(&song, &user)).await);
    assert_acts_as(get(&app, &audio_url_signer::sign_radio_stream_url(&station, &user)).await, &user);
    Ok(())
}

#[laravel::test(app = testing)]
async fn reject_signed_url_of_user_pending_deletion(app: Application) -> laravel::Result<()> {
    let mut user = User::factory().create().await?;
    let song = Song::factory().create().await?;
    let url = audio_url_signer::sign_song_play_url(&song, &user, false, &[]);
    update!(user { deletion_requested_at: app::models::now() }).await?;

    get(&app, &url).await.assert_unauthorized();
    // PHP's `abort(401)`, not the guest's redirect...
    let page = app.get(relative(&url)).header("accept", "text/html").await;
    page.assert_unauthorized();
    assert!(page.text().contains("Unauthorized"));
    let json = app.get(relative(&url)).header("accept", "application/json").await;
    json.assert_unauthorized();
    assert_eq!(json.json(), json!({ "message": "" }));
    Ok(())
}

#[laravel::test(app = testing)]
async fn reject_signed_url_edited_to_another_song(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = Song::factory().create().await?;
    let other = Song::factory().create().await?;
    let url = audio_url_signer::sign_song_play_url(&song, &user, false, &[]);

    get(&app, &url.replace(song.id.as_str(), other.id.as_str())).await.assert_unauthorized();
    // ...or to another user...
    let other_user = User::factory().create().await?;
    let edited = url.replace(
        user.public_id.as_deref().unwrap(),
        other_user.public_id.as_deref().unwrap(),
    );
    get(&app, &edited).await.assert_unauthorized();
    Ok(())
}

#[laravel::test(app = testing)]
async fn keep_signed_url_valid_for_the_whole_song_plus_half_an_hour(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let mut song = private_song_of(&app, &user).await?;
    update!(song { length: 3600.0 }).await?;
    let url = audio_url_signer::sign_song_play_url(&song, &user, false, &[]);

    app.travel(89.minutes());
    assert_plays(get(&app, &url).await);

    app.travel(2.minutes());
    get(&app, &url).await.assert_unauthorized();
    Ok(())
}

#[laravel::test(app = testing)]
async fn signed_url_of_a_deleted_user_is_not_found(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = Song::factory().create().await?;
    let url = audio_url_signer::sign_song_play_url(&song, &user, false, &[]);
    db::query!("DELETE FROM users WHERE id = {user.id}").delete().await?;

    // `firstOrFail()`'s ModelNotFoundException...
    let message = r"No query results for model [App\Models\User].";
    let json = app.get(relative(&url)).header("accept", "application/json").await;
    json.assert_not_found();
    assert_eq!(json.json(), json!({ "message": message }));
    let page = app.get(relative(&url)).header("accept", "text/html").await;
    page.assert_not_found();
    assert!(page.text().contains(r"No query results for model [App\Models\User]."));
    Ok(())
}

#[laravel::test(app = testing)]
async fn play_with_audio_or_api_token(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = private_song_of(&app, &user).await?;
    let token = token_manager::create_composite_token(&user).await?;
    let play = format!("/play/{}", song.id);

    for query in [format!("t={}", token.audio_token), format!("api_token={}", token.audio_token)] {
        assert_plays(app.get(format!("{play}?{query}")).await);
    }
    assert_plays(app.get(format!("{play}?t={}", token.token)).await);
    assert_plays(app.get(&play).token(&token.audio_token).await);
    // Another user's token authenticates them, who may not play it.
    let other = token_manager::create_composite_token(&User::factory().create().await?).await?;
    app.get(format!("{play}?t={}", other.audio_token)).await.assert_forbidden();
    assert_downloads(app.get(format!("/download/songs?songs[]={}&t={}", song.id, token.audio_token)).await);
    Ok(())
}

#[laravel::test(app = testing)]
async fn reject_requests_without_a_valid_token_or_signature(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = Song::factory().create().await?;
    let play = format!("/play/{}", song.id);
    let url = audio_url_signer::sign_song_play_url(&song, &user, false, &[]);
    let unsigned = url.split("&signature=").next().unwrap();

    // PHP's `abort(401)`: Laravel's errors.401 page, as iTunes.viewSong's parity check compares it...
    let expected = axum::body::to_bytes(app::http::errors::unauthorized_page().into_http().into_body(), usize::MAX)
        .await
        .unwrap();
    for path in [
        play.clone(),
        format!("{play}?t=1|wrong"),
        format!("{play}?t=0"),
        relative(unsigned).to_owned(),
        format!("{}&signature=deadbeef", relative(unsigned)),
    ] {
        let page = app.get(&path).await;
        page.assert_unauthorized();
        assert_eq!(page.text().as_bytes(), expected, "{path}");
    }

    // A token of a user who signed out...
    let token = token_manager::create_composite_token(&user).await?;
    token_manager::delete_composite_token(&token.token).await?;
    app.get(format!("{play}?t={}", token.audio_token)).await.assert_unauthorized();
    Ok(())
}
