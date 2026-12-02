//! Subsonic API key management: the regenerate case of tests/Feature/SubsonicApiKeyTest.php (its
//! show case is in `profile.rs`, its storage case in `subsonic.rs`) and
//! tests/Feature/Subsonic/ShowApiKeyCommandTest.php.

use app::models::User;
use app::services::{subsonic_auth, token_manager};
use laravel::model::update;
use laravel::testing::prelude::*;

fn api_key(user: &User) -> String {
    user.subsonic_api_key.as_deref().expect("new users get a key").to_owned()
}

#[laravel::test]
async fn regenerate_rotates_and_returns_new_key(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let old_key = api_key(&user);
    let token = token_manager::create_token(&user, &["*"]).await?.plain_text_token;

    let response = app
        .post("/api/me/subsonic-api-key/regenerate")
        .token(token)
        .json(serde_json::json!({}))
        .await;
    response.assert_ok().assert_json_path("id", user.public_id.clone());

    let new_key = response.json()["subsonic_api_key"].as_str().unwrap().to_owned();
    assert_ne!(new_key, old_key);
    assert_eq!(new_key.len(), 36, "{new_key} is a UUID");

    let stored = User::find(user.id).await?.unwrap();
    assert_eq!(api_key(&stored), new_key);
    assert_eq!(stored.subsonic_api_key_hash.as_deref(), Some(subsonic_auth::hash_api_key(&new_key).as_str()));

    // The new key signs in; the old one no longer does.
    let ping = |key: &str| format!("/rest/ping.view?f=json&apiKey={key}");
    app.get(ping(&new_key))
        .await
        .assert_json_path("subsonic-response.status", "ok");
    app.get(ping(&old_key))
        .await
        .assert_json_path("subsonic-response.error.code", 40);

    Ok(())
}

#[laravel::test]
async fn regenerate_needs_a_signed_in_user(app: Application) -> laravel::Result<()> {
    app.post("/api/me/subsonic-api-key/regenerate")
        .header("Accept", "application/json")
        .await
        .assert_status(401);

    Ok(())
}

#[laravel::test]
async fn prints_api_key_for_existing_user(app: Application) -> laravel::Result<()> {
    let mut user = User::factory().create().await?;
    update!(user { email: "alice@example.com" }).await?;

    app.command("koel:subsonic:apikey alice@example.com")
        .await
        .assert_successful()
        .assert_output_contains(&api_key(&user));

    Ok(())
}

#[laravel::test]
async fn fails_when_user_not_found(app: Application) -> laravel::Result<()> {
    app.command("koel:subsonic:apikey ghost@example.com")
        .await
        .assert_failed()
        .assert_error_output_contains("The user account cannot be found.");

    Ok(())
}
