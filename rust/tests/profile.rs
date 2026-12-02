//! `GET api/me` and the user JSON shapes (`UserResource`, `UserProspectResource`): the show part
//! of tests/Feature/SubsonicApiKeyTest.php and the `api/me` cases of tests/Feature/AuthTest.php,
//! plus the fields PHP shows only to the current user.

use app::http::resources;
use app::models::{Organization, User, UserPreferences, now};
use app::services::token_manager;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

async fn token(user: &User) -> laravel::Result<String> {
    Ok(token_manager::create_token(user, &["*"]).await?.plain_text_token)
}

async fn me(app: &Application, user: &User) -> laravel::Result<Value> {
    let response = app.get("/api/me").token(token(user).await?).await;
    response.assert_ok().assert_header("content-type", "application/json");

    Ok(response.json())
}

fn keys(value: &Value) -> Vec<&str> {
    value.as_object().unwrap().keys().map(String::as_str).collect()
}

#[laravel::test]
async fn me_shows_the_current_user_with_their_own_fields(app: Application) -> laravel::Result<()> {
    let preferences = UserPreferences::default()
        .set("lastfm_session_key", json!("my-lastfm-key"))?
        .set("volume", json!(4.5))?
        .to_column()?;
    let user = create!(User {
        organization_id: Organization::default_organization().await?.id,
        name: "Alice Ünicode",
        email: "alice@koel.test",
        password: "secret-password",
        preferences: preferences,
        avatar: "https://example.com/alice.png",
        subsonic_api_key: "my-subsonic-key",
    })
    .await?;

    let json = me(&app, &user).await?;

    assert_eq!(
        keys(&json),
        [
            "type",
            "id",
            "name",
            "email",
            "avatar",
            "preferences",
            "is_prospect",
            "sso_provider",
            "sso_id",
            "is_admin",
            "role",
            "abilities",
            "subsonic_api_key",
            "two_factor",
            "has_password",
            "permissions",
        ]
    );
    assert_eq!(json["type"], "users");
    assert_eq!(json["id"], json!(user.public_id));
    assert_eq!(json["name"], "Alice Ünicode");
    assert_eq!(json["email"], "alice@koel.test");
    assert_eq!(json["avatar"], "https://example.com/alice.png");
    // The preferences come decrypted, as PHP's cast reads them.
    assert_eq!(json["preferences"]["lastfm_session_key"], "my-lastfm-key");
    assert_eq!(json["preferences"]["volume"], 4.5);
    assert_eq!(json["is_prospect"], false);
    assert_eq!(json["sso_provider"], Value::Null);
    assert_eq!(json["is_admin"], false);
    assert_eq!(json["role"], "user");
    assert_eq!(json["abilities"], json!([]));
    assert_eq!(json["subsonic_api_key"], "my-subsonic-key");
    assert_eq!(json["two_factor"], false);
    assert_eq!(json["has_password"], true);
    // Nobody may edit or delete themselves through the user routes, not even an admin.
    assert_eq!(json["permissions"], json!({ "edit": false, "delete": false }));
    Ok(())
}

#[laravel::test]
async fn me_lists_the_abilities_of_the_users_role(app: Application) -> laravel::Result<()> {
    let admin = User::factory().admin().create().await?;
    let manager = User::factory().manager().create().await?;

    let json = me(&app, &admin).await?;
    assert_eq!(json["is_admin"], true);
    assert_eq!(json["role"], "admin");
    assert_eq!(
        json["abilities"],
        json!([
            "manage settings",
            "manage users",
            "manage songs",
            "manage radio stations",
            "manage podcasts"
        ])
    );
    assert_eq!(json["permissions"], json!({ "edit": false, "delete": false }));

    let json = me(&app, &manager).await?;
    assert_eq!(json["is_admin"], false);
    assert_eq!(json["role"], "manager");
    assert_eq!(
        json["abilities"],
        json!([
            "manage users",
            "manage songs",
            "manage radio stations",
            "manage podcasts"
        ])
    );
    Ok(())
}

#[laravel::test]
async fn me_shows_two_factor_and_a_missing_password(app: Application) -> laravel::Result<()> {
    let user = User::factory()
        .state(|user, _| user.two_factor_confirmed_at(now()))
        .create()
        .await?;
    let sso_user = User::factory()
        .state(|user, _| {
            user.password(None::<laravel::hash::PasswordHash>)
                .sso_provider("Google")
                .sso_id("123")
        })
        .create()
        .await?;

    assert_eq!(me(&app, &user).await?["two_factor"], true);

    let json = me(&app, &sso_user).await?;
    assert_eq!(json["has_password"], false);
    assert_eq!(json["sso_provider"], "Google");
    assert_eq!(json["sso_id"], "123");
    Ok(())
}

#[laravel::test]
async fn me_takes_neither_an_audio_token_nor_a_query_token(app: Application) -> laravel::Result<()> {
    let token = token_manager::create_composite_token(&User::factory().create().await?).await?;

    let requests = [
        app.get("/api/me"),
        app.get("/api/me").token(&token.audio_token),
        app.get(format!("/api/me?t={}", token.audio_token)),
        app.get(format!("/api/me?api_token={}", token.audio_token)),
        app.get(format!("/api/me?api_token={}", token.token)),
    ];
    for request in requests {
        request
            .header("accept", "application/json")
            .await
            .assert_status(401)
            .assert_json(json!({ "error": "Unauthenticated." }));
    }
    app.get("/api/me").token(&token.token).await.assert_ok();
    Ok(())
}

#[laravel::test]
async fn another_users_json_leaves_out_their_own_fields(_app: Application) -> laravel::Result<()> {
    let admin = User::factory().admin().create().await?;
    let manager = User::factory().manager().create().await?;
    let user = User::factory().create().await?;

    let json = resources::user(&user, &admin).await?;
    assert_eq!(
        keys(&json),
        [
            "type",
            "id",
            "name",
            "email",
            "avatar",
            "is_prospect",
            "sso_provider",
            "sso_id",
            "is_admin",
            "role",
            "permissions",
        ]
    );
    assert_eq!(json["permissions"], json!({ "edit": true, "delete": true }));

    // A manager may not manage an admin, whose role is above theirs.
    let json = resources::user(&admin, &manager).await?;
    assert_eq!(json["role"], "admin");
    assert_eq!(json["permissions"], json!({ "edit": false, "delete": false }));
    Ok(())
}

#[laravel::test]
async fn a_prospects_json(_app: Application) -> laravel::Result<()> {
    let prospect = User::factory().prospect().manager().create().await?;

    assert_eq!(
        resources::user_prospect(&prospect).await?,
        json!({
            "type": "users",
            "id": prospect.public_id,
            "name": prospect.name,
            "email": prospect.email,
            "avatar": prospect.avatar_url(),
            "role": "manager",
            "is_prospect": true,
        })
    );
    Ok(())
}
