//! Signing in and out and changing the password over HTTP, and `koel:admin:change-password`:
//! tests/Feature/AuthTest.php (its login, one-time token and logout tests; the token guard tests
//! are in `auth_tokens`), tests/Feature/ChangePasswordTest.php,
//! tests/Feature/KoelPlus/ChangePasswordTest.php and
//! tests/Feature/Commands/ChangePasswordCommandTest.php.

use app::mail::users::PasswordChanged;
use app::models::{Organization, PersonalAccessToken, User, now};
use app::services::{authentication_service, token_manager};
use laravel::mail;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::json;

/// `password: None` is a user who signed up through SSO and never set one.
async fn create_user(password: Option<&str>) -> laravel::Result<User> {
    let organization = Organization::default_organization().await?;
    let user = create!(User {
        organization_id: &organization.id,
        name: "Koel",
        email: "koel@koel.dev",
        password: password.unwrap_or("placeholder"),
    })
    .await?;
    if password.is_none() {
        set_password_column(&user, None).await?;
    }

    User::find_or_fail(user.id).await
}

/// Writes the column as it is, without hashing.
async fn set_password_column(user: &User, value: Option<&str>) -> laravel::Result<()> {
    let id = user.id;
    laravel::db::query!("UPDATE users SET password = {value} WHERE id = {id}")
        .update()
        .await?;
    Ok(())
}

async fn token(user: &User) -> laravel::Result<String> {
    Ok(token_manager::create_token(user, &["*"]).await?.plain_text_token)
}

async fn token_count(user: &User) -> laravel::Result<usize> {
    Ok(PersonalAccessToken::of(user).get().await?.len())
}

async fn password_is(user: &User, password: &str) -> laravel::Result<bool> {
    let user = User::find_or_fail(user.id).await?;
    Ok(match &user.password {
        Some(hash) => laravel::hash::check(password, hash).await,
        None => false,
    })
}

fn credentials() -> serde_json::Value {
    json!({ "email": "koel@koel.dev", "password": "secret" })
}

fn demo() -> Application {
    app::testing::configure().with_env("KOEL_DEMO", "true").create()
}

/// A PHP app that isn't running: a request handed to PHP gets the front door's 502.
fn without_php() -> Application {
    app::testing::configure()
        .with_env("KOEL_LEGACY_URL", "http://127.0.0.1:9")
        .create()
}

fn smtp() -> Application {
    app::testing::configure().with_env("MAIL_MAILER", "smtp").create()
}

#[laravel::test]
async fn log_in(app: Application) -> laravel::Result<()> {
    let user = create_user(Some("secret")).await?;

    let response = app.post("/api/me").json(credentials()).await;
    response.assert_ok();
    let json = response.json();
    for key in ["token", "audio-token"] {
        assert!(json[key].as_str().is_some_and(|token| token.contains('|')), "{json}");
    }
    assert_eq!(token_count(&user).await?, 2);

    app.post("/api/me")
        .json(json!({ "email": "koel@koel.dev", "password": "wrong-secret" }))
        .await
        .assert_unauthorized()
        .assert_json(json!({ "message": "Invalid credentials" }));
    app.post("/api/me")
        .json(json!({ "email": "nobody@koel.dev", "password": "secret" }))
        .await
        .assert_unauthorized();

    Ok(())
}

#[laravel::test]
async fn log_in_refuses_users_without_a_password_and_users_being_deleted(app: Application) -> laravel::Result<()> {
    let mut user = create_user(None).await?;
    app.post("/api/me").json(credentials()).await.assert_unauthorized();

    laravel::model::update!(user { password: "secret", deletion_requested_at: Some(now()) }).await?;
    app.post("/api/me")
        .json(credentials())
        .await
        .assert_unauthorized()
        .assert_json(json!({ "error": "Unauthenticated." }));
    assert_eq!(token_count(&user).await?, 0);

    Ok(())
}

#[laravel::test]
async fn log_in_rehashes_a_password_hashed_with_other_rounds(app: Application) -> laravel::Result<()> {
    let user = create_user(None).await?;
    // `password_hash('secret', PASSWORD_BCRYPT, ['cost' => 5])`, which PHP made; tests hash with
    // other rounds...
    set_password_column(&user, Some("$2y$05$93NqAqR69QV0no82OZmn8.Z0Ho7I7ECfFBDr4C2u/EGMUFfrT.F9W")).await?;

    app.post("/api/me").json(credentials()).await.assert_ok();

    let hash = User::find_or_fail(user.id).await?.password.unwrap();
    assert!(!hash.as_ref().starts_with("$2y$05$"), "{}", hash.as_ref());
    assert!(laravel::hash::check("secret", &hash).await);

    Ok(())
}

/// The two-factor challenge is still PHP's, so PHP signs in a user with two-factor on and keeps
/// the login token where its challenge finds it.
#[laravel::test(app = without_php)]
async fn log_in_with_two_factor_on_is_handed_to_php(app: Application) -> laravel::Result<()> {
    let mut user = create_user(Some("secret")).await?;
    laravel::model::update!(user { two_factor_confirmed_at: Some(now()) }).await?;

    app.post("/api/me").json(credentials()).await.assert_status(502);
    assert_eq!(token_count(&user).await?, 0);

    // A wrong password is still Rust's answer...
    app.post("/api/me")
        .json(json!({ "email": "koel@koel.dev", "password": "wrong" }))
        .await
        .assert_unauthorized();

    Ok(())
}

#[laravel::test]
async fn log_in_via_one_time_token(app: Application) -> laravel::Result<()> {
    let user = create_user(Some("secret")).await?;
    let token = authentication_service::generate_one_time_token(&user).await?;

    let response = app.post("/api/me/otp").json(json!({ "token": token })).await;
    response.assert_ok();
    assert!(response.json()["audio-token"].is_string());
    assert_eq!(token_count(&user).await?, 2);

    // A one-time token works once...
    app.post("/api/me/otp")
        .json(json!({ "token": token }))
        .await
        .assert_unauthorized()
        .assert_json(json!({ "message": "Invalid credentials" }));
    app.post("/api/me/otp").json(json!({})).await.assert_unauthorized();

    Ok(())
}

#[laravel::test]
async fn get_a_one_time_token(app: Application) -> laravel::Result<()> {
    let user = create_user(Some("secret")).await?;
    let api_token = token_manager::create_token(&user, &["*"]).await?.plain_text_token;

    let token = app.get("/api/one-time-token").token(&api_token).await.assert_ok().json()["token"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(token.len(), 24);

    app.post("/api/me/otp").json(json!({ "token": token })).await.assert_ok();
    app.get("/api/one-time-token")
        .header("accept", "application/json")
        .await
        .assert_unauthorized();

    Ok(())
}

#[laravel::test]
async fn log_out(app: Application) -> laravel::Result<()> {
    let user = create_user(Some("secret")).await?;

    let token = app.post("/api/me").json(credentials()).await.json()["token"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(token_count(&user).await?, 2); // 1 for API, 1 for audio token

    app.delete("/api/me").token(&token).await.assert_no_content();

    assert_eq!(token_count(&user).await?, 0);
    app.get("/api/me").token(&token).header("accept", "application/json").await.assert_unauthorized();
    // Without a token, or with an unknown one, there is nothing to do...
    app.delete("/api/me").await.assert_no_content();
    app.delete("/api/me").token("999|unknown").await.assert_no_content();

    Ok(())
}

#[laravel::test]
async fn log_out_other_sessions(app: Application) -> laravel::Result<()> {
    let user = create_user(Some("secret")).await?;

    let current = app.post("/api/me").json(credentials()).await.json();
    app.post("/api/me").json(credentials()).await.assert_ok();
    app.post("/api/me").json(credentials()).await.assert_ok();
    assert_eq!(token_count(&user).await?, 6);

    app.delete("/api/me/sessions/others")
        .token(current["token"].as_str().unwrap())
        .await
        .assert_no_content();

    assert_eq!(token_count(&user).await?, 2);
    for key in ["token", "audio-token"] {
        assert!(PersonalAccessToken::find_token(current[key].as_str().unwrap()).await?.is_some());
    }
    app.delete("/api/me/sessions/others")
        .header("accept", "application/json")
        .await
        .assert_unauthorized();

    Ok(())
}

#[laravel::test(app = demo)]
async fn log_out_other_sessions_is_disabled_in_demo(app: Application) -> laravel::Result<()> {
    let user = create_user(Some("secret")).await?;
    let current = token_manager::create_token(&user, &["*"]).await?.plain_text_token;
    let other = token_manager::create_token(&user, &["*"]).await?.plain_text_token;

    app.delete("/api/me/sessions/others")
        .token(&current)
        .await
        .assert_forbidden()
        .assert_json(json!({ "message": "This action is disabled in demo mode." }));

    assert!(PersonalAccessToken::find_token(&other).await?.is_some());

    Ok(())
}

// ChangePasswordTest

#[laravel::test(app = smtp)]
async fn change_password_with_valid_current_password(app: Application) -> laravel::Result<()> {
    let user = create_user(Some("old-secret")).await?;
    let mail = mail::fake();

    let response = app
        .put("/api/me/password")
        .token(token(&user).await?)
        .json(json!({ "current_password": "old-secret", "new_password": "new-secret-1234" }))
        .await;

    response.assert_no_content();
    assert!(response.header("authorization").is_some());
    assert!(password_is(&user, "new-secret-1234").await?);
    mail.assert_queued_where::<PasswordChanged>(|queued| queued.has_to("koel@koel.dev"));

    Ok(())
}

#[laravel::test]
async fn change_password_revokes_other_sessions_but_keeps_the_current_one(app: Application) -> laravel::Result<()> {
    let user = create_user(Some("old-secret")).await?;
    let current = token_manager::create_composite_token(&user).await?;
    let other = token_manager::create_composite_token(&user).await?;

    let response = app
        .put("/api/me/password")
        .token(&current.token)
        .json(json!({ "current_password": "old-secret", "new_password": "new-secret-1234" }))
        .await;
    response.assert_no_content();
    let new_api_token = response.header("authorization").unwrap().to_owned();

    assert!(PersonalAccessToken::find_token(&other.token).await?.is_none());
    assert!(PersonalAccessToken::find_token(&other.audio_token).await?.is_none());
    assert!(PersonalAccessToken::find_token(&current.token).await?.is_none());
    assert!(PersonalAccessToken::find_token(&current.audio_token).await?.is_some());
    app.get("/api/me").token(&new_api_token).await.assert_ok();

    // Signing out with the new token still revokes the audio token issued at login...
    app.delete("/api/me").token(&new_api_token).await.assert_no_content();
    assert_eq!(token_count(&user).await?, 0);

    Ok(())
}

#[laravel::test]
async fn change_password_with_invalid_current_password_fails(app: Application) -> laravel::Result<()> {
    let user = create_user(Some("old-secret")).await?;

    app.put("/api/me/password")
        .token(token(&user).await?)
        .json(json!({ "current_password": "wrong", "new_password": "new-secret-1234" }))
        .await
        .assert_unprocessable()
        .assert_json(json!({
            "message": "Invalid current password",
            "errors": { "current_password": ["Invalid current password"] },
        }));

    assert!(password_is(&user, "old-secret").await?);

    Ok(())
}

#[laravel::test]
async fn set_first_password_without_current_password(app: Application) -> laravel::Result<()> {
    let user = create_user(None).await?;

    app.put("/api/me/password")
        .token(token(&user).await?)
        .json(json!({ "new_password": "new-secret-1234" }))
        .await
        .assert_no_content();

    assert!(password_is(&user, "new-secret-1234").await?);

    Ok(())
}

#[laravel::test]
async fn set_first_password_without_current_password_when_stored_password_is_empty(
    app: Application,
) -> laravel::Result<()> {
    let user = create_user(Some("old-secret")).await?;
    set_password_column(&user, Some("")).await?;

    app.put("/api/me/password")
        .token(token(&user).await?)
        .json(json!({ "new_password": "new-secret-1234" }))
        .await
        .assert_no_content();

    assert!(password_is(&user, "new-secret-1234").await?);

    Ok(())
}

#[laravel::test]
async fn change_password_requires_both_fields(app: Application) -> laravel::Result<()> {
    let user = create_user(Some("old-secret")).await?;

    app.put("/api/me/password")
        .token(token(&user).await?)
        .json(json!({ "current_password": "old-secret" }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["new_password"]);
    app.put("/api/me/password")
        .token(token(&user).await?)
        .json(json!({ "new_password": "new-secret-1234" }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["current_password"]);
    app.put("/api/me/password")
        .token(token(&user).await?)
        .json(json!({}))
        .await
        .assert_unprocessable()
        .assert_json(json!({
            "message": "The current password field is required. (and 1 more error)",
            "errors": {
                "current_password": ["The current password field is required."],
                "new_password": ["The new password field is required."],
            },
        }));
    // koel's non-production password rule: at least 6 characters...
    app.put("/api/me/password")
        .token(token(&user).await?)
        .json(json!({ "current_password": "old-secret", "new_password": "short" }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["new_password"]);

    assert!(password_is(&user, "old-secret").await?);

    Ok(())
}

#[laravel::test(app = demo)]
async fn change_password_is_disabled_in_demo(app: Application) -> laravel::Result<()> {
    let user = create_user(Some("old-secret")).await?;

    app.put("/api/me/password")
        .token(token(&user).await?)
        .json(json!({ "current_password": "old-secret", "new_password": "new-secret-1234" }))
        .await
        .assert_no_content();

    assert!(password_is(&user, "old-secret").await?);

    Ok(())
}

// KoelPlus/ChangePasswordTest

#[laravel::test]
async fn sso_user_without_password_sets_one_without_current_password(app: Application) -> laravel::Result<()> {
    let mut user = create_user(None).await?;
    laravel::model::update!(user { sso_provider: Some("Google".to_owned()), sso_id: Some("abc123".to_owned()) }).await?;

    app.put("/api/me/password")
        .token(token(&user).await?)
        .json(json!({ "new_password": "new-secret-1234" }))
        .await
        .assert_no_content();

    assert!(password_is(&user, "new-secret-1234").await?);

    Ok(())
}

#[laravel::test]
async fn sso_user_with_password_must_confirm_current_password(app: Application) -> laravel::Result<()> {
    let mut user = create_user(Some("old-secret")).await?;
    laravel::model::update!(user { sso_provider: Some("OpenID Connect".to_owned()), sso_id: Some("abc123".to_owned()) }).await?;

    app.put("/api/me/password")
        .token(token(&user).await?)
        .json(json!({ "new_password": "new-secret-1234" }))
        .await
        .assert_unprocessable();

    app.put("/api/me/password")
        .token(token(&user).await?)
        .json(json!({ "current_password": "old-secret", "new_password": "new-secret-1234" }))
        .await
        .assert_no_content();

    assert!(password_is(&user, "new-secret-1234").await?);

    Ok(())
}

#[laravel::test]
async fn change_password_forbidden_for_reverse_proxy_users(app: Application) -> laravel::Result<()> {
    let mut user = create_user(None).await?;
    laravel::model::update!(user { sso_provider: Some("Reverse Proxy".to_owned()), sso_id: Some("abc123".to_owned()) }).await?;

    app.put("/api/me/password")
        .token(token(&user).await?)
        .json(json!({ "new_password": "new-secret-1234" }))
        .await
        .assert_forbidden()
        .assert_json(json!({ "message": "Password is managed by your SSO provider." }));

    assert!(User::find_or_fail(user.id).await?.password.is_none());

    Ok(())
}

// ChangePasswordCommandTest

#[laravel::test]
async fn change_password_for_default_admin(app: Application) -> laravel::Result<()> {
    let admin = app::repositories::users::get_or_create_first_admin().await?;

    app.command("koel:admin:change-password")
        .expects_password("Your desired password", "new-password")
        .expects_password("Again, just to be sure", "new-password")
        .await
        .assert_successful();

    assert!(password_is(&admin, "new-password").await?);

    Ok(())
}

#[laravel::test]
async fn change_password_for_specific_user_and_revoke_their_tokens(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    token_manager::create_composite_token(&user).await?;

    app.command_args(["koel:admin:change-password", user.email.as_str()])
        .expects_password("Your desired password", "secret123")
        .expects_password("Again, just to be sure", "secret123")
        .await
        .assert_successful();

    assert!(password_is(&user, "secret123").await?);
    assert_eq!(token_count(&user).await?, 0);

    Ok(())
}

#[laravel::test]
async fn change_password_asks_again_until_the_passwords_match(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    app.command_args(["koel:admin:change-password", user.email.as_str()])
        .expects_password("Your desired password", "secret123")
        .expects_password("Again, just to be sure", "secret456")
        .expects_password("Your desired password", "secret789")
        .expects_password("Again, just to be sure", "secret789")
        .await
        .assert_successful()
        .assert_error_output_contains("The passwords do not match. Try again maybe?");

    assert!(password_is(&user, "secret789").await?);

    Ok(())
}

#[laravel::test]
async fn change_password_fails_for_non_existent_user(app: Application) {
    app.command("koel:admin:change-password nobody@example.com")
        .await
        .assert_failed()
        .assert_error_output_contains("The user account cannot be found.");
}
