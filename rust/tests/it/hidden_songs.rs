//! Port of tests/Feature/KoelPlus/HiddenSongTest.php, plus the Plus gate and
//! `ChangeSongsHiddenStatusRequest`'s PHP-shaped 422s.

use std::sync::Arc;

use app::enums::Edition;
use app::models::{HiddenSong, Song, User};
use app::services::license::LicenseStatus;
use app::services::token_manager;
use laravel::db::col;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

fn as_plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

async fn token(user: &User) -> laravel::Result<String> {
    Ok(token_manager::create_token(user, &["*"]).await?.plain_text_token)
}

async fn post(app: &Application, path: &str, body: Value, user: &User) -> laravel::Result<TestResponse> {
    Ok(app.post(path).token(token(user).await?).json(body).await)
}

async fn hidden_ids(user: &User) -> laravel::Result<Vec<String>> {
    let mut ids: Vec<String> = HiddenSong::query()
        .filter(col("user_id").eq(user.id))
        .get()
        .await?
        .into_iter()
        .map(|hidden| hidden.song_id.to_string())
        .collect();
    ids.sort();
    Ok(ids)
}

async fn hide(user: &User, song: &Song) -> laravel::Result<HiddenSong> {
    create!(HiddenSong { user_id: user.id, song_id: song.id.clone() }).await
}

#[laravel::test]
async fn hides_songs(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let user = User::factory().create().await?;
    let first = create!(Song::factory() { owner_id: user.id }).await?;
    let second = create!(Song::factory() { owner_id: user.id }).await?;

    post(&app, "/api/songs/hide", json!({ "songs": [first.id, second.id] }), &user)
        .await?
        .assert_no_content();
    let mut expected = vec![first.id.to_string(), second.id.to_string()];
    expected.sort();
    assert_eq!(hidden_ids(&user).await?, expected);

    // Hiding again keeps the existing rows (syncWithoutDetaching).
    let before = HiddenSong::query().filter(col("user_id").eq(user.id)).get().await?;
    post(&app, "/api/songs/hide", json!({ "songs": [first.id, first.id] }), &user)
        .await?
        .assert_no_content();
    let after = HiddenSong::query().filter(col("user_id").eq(user.id)).get().await?;
    assert_eq!(
        before.iter().map(|row| row.id).collect::<Vec<_>>(),
        after.iter().map(|row| row.id).collect::<Vec<_>>()
    );

    Ok(())
}

#[laravel::test]
async fn unhides_songs(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let user = User::factory().create().await?;
    let other = User::factory().create().await?;
    let first = create!(Song::factory() { owner_id: user.id }).await?;
    let second = create!(Song::factory() { owner_id: user.id }).await?;
    hide(&user, &first).await?;
    hide(&user, &second).await?;
    hide(&other, &first).await?;

    post(&app, "/api/songs/unhide", json!({ "songs": [first.id] }), &user)
        .await?
        .assert_no_content();

    assert_eq!(hidden_ids(&user).await?, vec![second.id.to_string()]);
    assert_eq!(hidden_ids(&other).await?, vec![first.id.to_string()]);

    Ok(())
}

#[laravel::test]
async fn cannot_hide_inaccessible_songs(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let user = User::factory().create().await?;
    let owner = User::factory().create().await?;
    let mine = create!(Song::factory() { owner_id: user.id }).await?;
    let private = create!(Song::factory() { owner_id: owner.id, is_public: false }).await?;

    post(&app, "/api/songs/hide", json!({ "songs": [mine.id, private.id] }), &user)
        .await?
        .assert_forbidden();

    assert!(hidden_ids(&user).await?.is_empty());

    Ok(())
}

#[laravel::test]
async fn lists_hidden_songs(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { owner_id: user.id }).await?;
    create!(Song::factory() { owner_id: user.id }).await?;
    hide(&user, &song).await?;

    let response = app.get("/api/songs/hidden").token(token(&user).await?).await;
    response
        .assert_ok()
        .assert_json_count(1)
        .assert_json_path("0.id", song.id.as_str())
        .assert_json_path("0.hidden", true)
        .assert_json_path("0.type", "songs");

    Ok(())
}

#[laravel::test]
async fn routes_are_plus_only(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { owner_id: user.id }).await?;

    app.get("/api/songs/hidden")
        .token(token(&user).await?)
        .await
        .assert_not_found();
    for path in ["/api/songs/hide", "/api/songs/unhide"] {
        post(&app, path, json!({ "songs": [song.id] }), &user)
            .await?
            .assert_not_found();
        // The gate runs before validation.
        post(&app, path, json!({}), &user).await?.assert_not_found();
    }
    assert!(hidden_ids(&user).await?.is_empty());

    as_plus(&app);
    app.post("/api/songs/hide").json(json!({ "songs": [song.id] })).await.assert_unauthorized();

    Ok(())
}

#[laravel::test]
async fn rejects_invalid_input_with_every_message_php_gives(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { owner_id: user.id }).await?;
    let id = song.id.to_string();
    let invalid = "The selected songs is invalid.";

    for (body, messages) in [
        (json!({}), json!(["The songs field is required."])),
        (json!({ "songs": [] }), json!(["The songs field is required."])),
        (json!({ "songs": "" }), json!(["The songs field is required."])),
        (json!({ "songs": null }), json!(["The songs field is required."])),
        (json!({ "songs": [id, "nope"] }), json!([invalid])),
        (json!({ "songs": [null] }), json!([invalid])),
        // `exists` is skipped once `array` fails.
        (json!({ "songs": "nope" }), json!(["The songs must be an array."])),
        (json!({ "songs": id }), json!(["The songs must be an array."])),
    ] {
        post(&app, "/api/songs/hide", body, &user)
            .await?
            .assert_unprocessable()
            .assert_json_path("errors.songs", messages);
    }
    assert!(hidden_ids(&user).await?.is_empty());

    // A JSON object's values are checked as a list, as PHP decodes it to an array.
    post(&app, "/api/songs/hide", json!({ "songs": { "a": id } }), &user)
        .await?
        .assert_no_content();
    assert_eq!(hidden_ids(&user).await?, vec![id]);

    Ok(())
}
