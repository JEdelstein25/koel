//! `GET api/songs/{song}/waveform`: tests/Feature/SongWaveformTest.php and
//! tests/Feature/KoelPlus/SongWaveformTest.php, plus the route's cache headers and the order of its
//! 404s.

use std::sync::Arc;

use app::enums::Edition;
use app::models::{Song, SongAnalysis, User};
use app::services::license::LicenseStatus;
use app::services::token_manager;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::json;

fn as_edition(app: &Application, edition: Edition) {
    app.swap_as(Arc::new(edition) as Arc<dyn LicenseStatus>);
}

async fn get(app: &Application, user: &User, song: &str, if_none_match: Option<&str>) -> laravel::Result<TestResponse> {
    let token = token_manager::create_token(user, &["*"]).await?.plain_text_token;
    let mut request = app
        .get(format!("/api/songs/{song}/waveform"))
        .token(token)
        .header("accept", "application/json");
    if let Some(etag) = if_none_match {
        request = request.header("if-none-match", etag);
    }

    Ok(request.await)
}

async fn analyzed_song(owner: &User, waveform: serde_json::Value) -> laravel::Result<Song> {
    let song = create!(Song::factory() { owner_id: owner.id }).await?;
    create!(SongAnalysis::factory() { song_id: song.id.clone(), waveform: waveform }).await?;

    Ok(song)
}

#[laravel::test]
async fn not_available_without_koel_plus(app: Application) -> laravel::Result<()> {
    as_edition(&app, Edition::Community);
    let user = User::factory().create().await?;
    let song = analyzed_song(&user, json!([0.1])).await?;

    get(&app, &user, &song.id.to_string(), None).await?.assert_not_found();

    Ok(())
}

#[laravel::test]
async fn fetch_waveform_with_cache_headers(app: Application) -> laravel::Result<()> {
    as_edition(&app, Edition::Plus);
    let user = User::factory().create().await?;
    let song = analyzed_song(&user, json!([0.1, 0.5, 1.0])).await?;

    let response = get(&app, &user, &song.id.to_string(), None).await?;
    response.assert_ok();
    // PHP's json_encode drops a whole float's `.0`; the ETag is PHP's hash('xxh128') of that body.
    assert_eq!(response.text(), r#"{"waveform":[0.1,0.5,1]}"#);
    response.assert_header("cache-control", "no-cache, private");
    response.assert_header("etag", "\"3f048ef39c672948882f4a2ad77e82d7\"");

    for matching in [
        "\"3f048ef39c672948882f4a2ad77e82d7\"",
        "W/\"3f048ef39c672948882f4a2ad77e82d7\"",
        "\"other\", \"3f048ef39c672948882f4a2ad77e82d7\"",
        "*",
    ] {
        let response = get(&app, &user, &song.id.to_string(), Some(matching)).await?;
        response.assert_status(304);
        assert_eq!(response.text(), "", "{matching}");
        response.assert_header("etag", "\"3f048ef39c672948882f4a2ad77e82d7\"");
        response.assert_header_missing("content-type");
    }

    get(&app, &user, &song.id.to_string(), Some("\"3f048ef39c672948882f4a2ad77e82d8\""))
        .await?
        .assert_ok();

    Ok(())
}

#[laravel::test]
async fn not_found_for_an_unanalyzed_song(app: Application) -> laravel::Result<()> {
    as_edition(&app, Edition::Plus);
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { owner_id: user.id }).await?;

    get(&app, &user, &song.id.to_string(), None).await?.assert_not_found();

    Ok(())
}

#[laravel::test]
async fn forbidden_for_an_inaccessible_song(app: Application) -> laravel::Result<()> {
    as_edition(&app, Edition::Plus);
    let song = create!(Song::factory() { is_public: false }).await?;
    create!(SongAnalysis::factory() { song_id: song.id.clone() }).await?;
    let user = User::factory().create().await?;

    get(&app, &user, &song.id.to_string(), None).await?.assert_forbidden();

    Ok(())
}

/// PHP binds the song before `RestrictPlusFeatures`, so an unknown song gets the model's 404 in
/// either edition.
#[laravel::test]
async fn an_unknown_song_is_the_model_404_in_community(app: Application) -> laravel::Result<()> {
    as_edition(&app, Edition::Community);
    let user = User::factory().create().await?;
    let id = "01a2366f-0000-7000-8000-000000000000";

    get(&app, &user, id, None).await?.assert_not_found().assert_json_path(
        "message",
        format!("No query results for model [App\\Models\\Song] {id}"),
    );

    Ok(())
}
