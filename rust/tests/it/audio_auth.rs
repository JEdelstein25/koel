//! PHP's `audio.auth` (`app::http::auth::AudioRequest`) on `song.play`, `radio.stream` and
//! `songs.download`: tests/Feature/SignedAudioUrlTest.php's signature cases and the token cases of
//! tests/Feature/SongPlayTest.php, against stand-in routes until those routes move to Rust.

use app::http::auth::AudioRequest;
use app::models::{RadioStation, Song, User};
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
        route.get("/play/{song}", acting_as);
        route.get("/play/{song}/{transcode}", acting_as);
        route.get("/radio/stream/{station}", acting_as);
        route.get("/download/songs", acting_as);
    });
}

fn testing() -> Application {
    app::testing::configure()
        .with_env("APP_URL", "http://localhost")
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

#[laravel::test(app = testing)]
async fn play_with_signed_url(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = Song::factory().create().await?;

    for transcode in [false, true] {
        let url = audio_url_signer::sign_song_play_url(&song, &user, transcode, &[]);
        assert_acts_as(get(&app, &url).await, &user);
        // `time` (the player's position) may be added or changed...
        assert_acts_as(get(&app, &format!("{url}&time=42")).await, &user);
    }
    let url = audio_url_signer::sign_song_play_url(&song, &user, false, &[("0", "flac"), ("1", "alac")]);
    assert_acts_as(get(&app, &url).await, &user);

    // A signed URL needs no token, and a wrong one doesn't spoil it...
    let url = audio_url_signer::sign_song_play_url(&song, &user, false, &[]);
    assert_acts_as(app.get(relative(&url)).token("1|nope").await, &user);
    Ok(())
}

#[laravel::test(app = testing)]
async fn stream_radio_and_download_with_signed_urls(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = Song::factory().create().await?;
    let station = create!(RadioStation::factory() { user: &user }).await?;

    assert_acts_as(get(&app, &audio_url_signer::sign_song_download_url(&song, &user)).await, &user);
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
    let song = create!(Song::factory() { length: 3600.0 }).await?;
    let url = audio_url_signer::sign_song_play_url(&song, &user, false, &[]);

    app.travel(89.minutes());
    assert_acts_as(get(&app, &url).await, &user);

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
    let song = Song::factory().create().await?;
    let token = token_manager::create_composite_token(&user).await?;
    let play = format!("/play/{}", song.id);

    for query in [format!("t={}", token.audio_token), format!("api_token={}", token.audio_token)] {
        assert_acts_as(app.get(format!("{play}?{query}")).await, &user);
    }
    assert_acts_as(app.get(format!("{play}?t={}", token.token)).await, &user);
    assert_acts_as(app.get(&play).token(&token.audio_token).await, &user);
    assert_acts_as(
        app.get(format!("/download/songs?songs[]={}&t={}", song.id, token.audio_token)).await,
        &user,
    );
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
