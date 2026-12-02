//! Forgot and reset password over `password_resets`: tests/Feature/ForgotPasswordTest.php, plus
//! the broker's expiry, invitations, token revocation, and links PHP and Rust mailed each other.

use std::path::{Path, PathBuf};

use app::mail::users::{PasswordChanged, ResetPassword};
use app::models::{Organization, PersonalAccessToken, User};
use app::services::token_manager;
use app::testing::SharedDatabase;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use laravel::db;
use laravel::mail;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

fn legacy_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/password_reset/legacy.php")
}

async fn create_user(email: &str, invitation_token: Option<&str>) -> laravel::Result<User> {
    let organization = Organization::default_organization().await?;
    let user = create!(User {
        organization_id: &organization.id,
        name: "Koel",
        email,
        password: "old-password",
        ..
    })
    .await?;
    if let Some(token) = invitation_token {
        let id = user.id;
        db::query!("UPDATE users SET invitation_token = {token} WHERE id = {id}")
            .update()
            .await?;
    }

    User::find_or_fail(user.id).await
}

async fn password_is(user: &User, password: &str) -> laravel::Result<bool> {
    let user = User::find_or_fail(user.id).await?;
    Ok(match &user.password {
        Some(hash) => laravel::hash::check(password, hash).await,
        None => false,
    })
}

async fn reset_rows(email: &str) -> laravel::Result<i64> {
    db::query!("SELECT COUNT(*) FROM password_resets WHERE email = {email}")
        .scalar::<i64>()
        .await
        .map(Option::unwrap_or_default)
}

/// The token of the newest reset link mailed to the address: `#/reset-password/<base64 of email|token>`.
fn mailed_token(mail: &mail::MailFake, email: &str) -> String {
    let sent = mail.sent::<ResetPassword>();
    let url = &sent.last().expect("a reset link was mailed").mailable().url;
    let payload = String::from_utf8(STANDARD.decode(url.rsplit('/').next().unwrap()).unwrap()).unwrap();
    let (address, token) = payload.split_once('|').unwrap();
    assert_eq!(address, email);
    token.to_owned()
}

async fn request_link(app: &Application, email: &str) {
    app.post("/api/forgot-password")
        .json(json!({ "email": email }))
        .await
        .assert_no_content();
}

#[laravel::test]
async fn answer_the_same_way_for_an_address_without_an_account(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();

    request_link(&app, "foo@bar.com").await;

    mail.assert_nothing_sent();
    assert_eq!(reset_rows("foo@bar.com").await?, 0);
    Ok(())
}

fn music_example() -> Application {
    app::testing::configure()
        .with_env("APP_URL", "https://music.example.com")
        .create()
}

#[laravel::test(app = music_example)]
async fn reset_link_points_to_app_url_whatever_the_request_host(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    create_user("koel@koel.dev", None).await?;

    app.post("/api/forgot-password")
        .header("Host", "evil.example")
        .header("X-Forwarded-Host", "evil.example")
        .json(json!({ "email": "koel@koel.dev" }))
        .await
        .assert_no_content();

    mail.assert_sent_where::<ResetPassword>(|sent| {
        sent.has_to("koel@koel.dev")
            && sent
                .html()
                .is_some_and(|html| html.contains("https://music.example.com/#/reset-password/"))
    });
    Ok(())
}

#[laravel::test]
async fn a_new_link_replaces_the_earlier_one(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let user = create_user("koel@koel.dev", None).await?;

    request_link(&app, "koel@koel.dev").await;
    let first = mailed_token(&mail, "koel@koel.dev");
    request_link(&app, "koel@koel.dev").await;
    assert_eq!(reset_rows("koel@koel.dev").await?, 1);

    app.post("/api/reset-password")
        .json(json!({ "email": "koel@koel.dev", "password": "new-password", "token": first }))
        .await
        .assert_status(422);
    assert!(password_is(&user, "old-password").await?);
    Ok(())
}

/// The password-changed notice goes out only with a real mailer.
fn smtp() -> Application {
    app::testing::configure().with_env("MAIL_MAILER", "smtp").create()
}

#[laravel::test(app = smtp)]
async fn reset_password(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let user = create_user("koel@koel.dev", None).await?;
    token_manager::create_composite_token(&user).await?;
    request_link(&app, "koel@koel.dev").await;

    app.post("/api/reset-password")
        .json(json!({
            "email": "koel@koel.dev",
            "password": "new-password",
            "token": mailed_token(&mail, "koel@koel.dev"),
        }))
        .await
        .assert_no_content();

    assert!(password_is(&user, "new-password").await?);
    assert!(PersonalAccessToken::of(&user).get().await?.is_empty());
    assert_eq!(reset_rows("koel@koel.dev").await?, 0);
    mail.assert_queued_where::<PasswordChanged>(|queued| queued.has_to("koel@koel.dev"));
    Ok(())
}

#[laravel::test]
async fn reset_password_accepts_a_pending_invitation(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let user = create_user("invitee@koel.dev", Some("invitation-token")).await?;
    request_link(&app, "invitee@koel.dev").await;

    app.post("/api/reset-password")
        .json(json!({
            "email": "invitee@koel.dev",
            "password": "new-password",
            "token": mailed_token(&mail, "invitee@koel.dev"),
        }))
        .await
        .assert_no_content();

    let user = User::find_or_fail(user.id).await?;
    assert_eq!(user.invitation_token, None);
    assert!(user.invitation_accepted_at.is_some());
    Ok(())
}

#[laravel::test]
async fn reset_password_failed(app: Application) -> laravel::Result<()> {
    let user = create_user("koel@koel.dev", None).await?;

    let response = app
        .post("/api/reset-password")
        .json(json!({ "email": "koel@koel.dev", "password": "new-password", "token": "invalid-token" }))
        .await;

    response.assert_status(422);
    assert_eq!(
        response.json()["errors"],
        json!({ "token": ["Invalid or expired token."] })
    );
    assert!(password_is(&user, "old-password").await?);
    Ok(())
}

#[laravel::test]
async fn an_expired_link_fails(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let user = create_user("koel@koel.dev", None).await?;
    request_link(&app, "koel@koel.dev").await;
    let token = mailed_token(&mail, "koel@koel.dev");

    let created = app::models::now() - laravel::time::SignedDuration::from_mins(61);
    db::table("password_resets")
        .update(db::values! { created_at: created })
        .await?;

    app.post("/api/reset-password")
        .json(json!({ "email": "koel@koel.dev", "password": "new-password", "token": token }))
        .await
        .assert_status(422);
    assert!(password_is(&user, "old-password").await?);
    Ok(())
}

fn demo() -> Application {
    app::testing::configure().with_env("KOEL_DEMO", "true").create()
}

#[laravel::test(app = demo)]
async fn disabled_in_demo(app: Application) -> laravel::Result<()> {
    create_user("koel@koel.dev", None).await?;

    app.post("/api/reset-password")
        .json(json!({ "email": "koel@koel.dev", "password": "new-password", "token": "any" }))
        .await
        .assert_forbidden();
    app.post("/api/forgot-password")
        .json(json!({ "email": "koel@koel.dev" }))
        .await
        .assert_forbidden();
    Ok(())
}

#[laravel::test]
async fn a_link_php_mailed_resets_through_rust(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_password_reset_php_issued") else {
        return Ok(());
    };
    let token: String = serde_json::from_str(&shared.php(&legacy_script(), &["issue", "admin@koel.test"], ""))?;

    let rust = shared.app();
    rust.post("/api/reset-password")
        .json(json!({ "email": "admin@koel.test", "password": "rust-new-password", "token": token }))
        .await
        .assert_no_content();

    rust.scope(async || {
        let admin = User::first_where(User::email.eq("admin@koel.test")).await?.unwrap();
        assert!(password_is(&admin, "rust-new-password").await?);
        assert_eq!(reset_rows("admin@koel.test").await?, 0);
        Ok(())
    })
    .await
}

#[laravel::test]
async fn a_link_rust_mailed_resets_through_php(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_password_reset_rust_issued") else {
        return Ok(());
    };
    let rust = shared.app();
    let token = rust
        .scope(async || {
            let mail = mail::fake();
            request_link(&rust, "admin@koel.test").await;
            Ok::<_, laravel::Error>(mailed_token(&mail, "admin@koel.test"))
        })
        .await?;

    let input = json!({ "email": "admin@koel.test", "password": "php-new-password", "token": token });
    let result: Value = serde_json::from_str(&shared.php(&legacy_script(), &["reset"], &input.to_string()))?;

    assert_eq!(result, json!({ "reset": true, "password_matches": true, "resets_left": 0 }));
    Ok(())
}
