//! Two-factor authentication over HTTP and in `two_factor_authenticator`:
//! tests/Feature/Auth/TwoFactorAuthTest.php and tests/Unit/Services/Auth/TwoFactorAuthenticatorTest.php,
//! plus a known-answer check against PHP: a secret and recovery codes PHP enrolled work in Rust, and a
//! user Rust enrolled signs in on PHP's challenge route.

use std::path::Path;

use app::mail::users::{TwoFactorDisabled, TwoFactorEnabled};
use app::models::{Organization, User, now};
use app::services::{authentication_service, two_factor_authenticator as two_factor};
use app::testing::SharedDatabase;
use laravel::mail;
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use serde_json::{Value, json};

async fn create_user() -> laravel::Result<User> {
    let organization = Organization::default_organization().await?;
    let user = create!(User {
        organization_id: &organization.id,
        name: "Koel",
        email: "koel@koel.dev",
        password: "secret",
    })
    .await?;

    User::find_or_fail(user.id).await
}

async fn create_user_with_two_factor_enabled() -> laravel::Result<User> {
    let mut user = create_user().await?;
    two_factor::enroll(&mut user).await?;
    two_factor::confirm(&mut user, two_factor::generate_recovery_codes()).await?;

    User::find_or_fail(user.id).await
}

fn unix_time() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

fn current_code(user: &User) -> String {
    two_factor::code(user.two_factor_secret.as_deref().unwrap(), unix_time()).unwrap()
}

fn recovery_codes(user: &User) -> Option<Vec<String>> {
    user.two_factor_recovery_codes.as_deref().cloned()
}

async fn login_token(app: &Application) -> String {
    let response = app
        .post("/api/me")
        .json(json!({ "email": "koel@koel.dev", "password": "secret" }))
        .await;
    response.assert_ok();
    assert_eq!(response.json()["two_factor"], true);

    response.json()["login_token"].as_str().unwrap().to_owned()
}

fn demo() -> Application {
    app::testing::configure().with_env("KOEL_DEMO", "true").create()
}

fn smtp() -> Application {
    app::testing::configure().with_env("MAIL_MAILER", "smtp").create()
}

#[laravel::test]
async fn login_without_two_factor_works_as_before(app: Application) -> laravel::Result<()> {
    create_user().await?;

    let response = app
        .post("/api/me")
        .json(json!({ "email": "koel@koel.dev", "password": "secret" }))
        .await;
    response.assert_ok();
    assert!(response.json().get("two_factor").is_none());
    assert!(response.json()["token"].is_string());

    Ok(())
}

#[laravel::test]
async fn enrollment_returns_a_provisioning_uri_and_an_unconfirmed_secret(app: Application) -> laravel::Result<()> {
    let user = create_user().await?;
    let token = app::services::token_manager::create_token(&user, &["*"]).await?.plain_text_token;

    let response = app.post("/api/me/two-factor").token(&token).await;
    response.assert_ok();
    let uri = response.json()["provisioning_uri"].as_str().unwrap().to_owned();

    let user = User::find_or_fail(user.id).await?;
    let secret = user.two_factor_secret.as_deref().unwrap().to_owned();
    assert_eq!(secret.len(), 32);
    assert!(secret.bytes().all(|b| b.is_ascii_uppercase() || (b'2'..=b'7').contains(&b)));
    // RobThree's getQRText, with APP_NAME as the issuer...
    assert_eq!(
        uri,
        format!("otpauth://totp/koel%40koel.dev?secret={secret}&issuer=Koel&period=30&algorithm=SHA1&digits=6")
    );
    // ...and PHP's escaped slashes in the body.
    assert!(response.text().contains(r"otpauth:\/\/totp\/koel%40koel.dev"));
    assert!(user.two_factor_confirmed_at.is_none());
    assert!(user.two_factor_recovery_codes.is_none());

    Ok(())
}

#[laravel::test]
async fn enrollment_is_denied_when_two_factor_is_already_enabled(app: Application) -> laravel::Result<()> {
    let user = create_user_with_two_factor_enabled().await?;

    app.post("/api/me/two-factor")
        .acting_as(&user)
        .await
        .assert_unprocessable()
        .assert_json(json!({ "message": "" }));

    let after = User::find_or_fail(user.id).await?;
    assert_eq!(after.two_factor_secret.as_deref(), user.two_factor_secret.as_deref());
    assert_eq!(after.two_factor_confirmed_at, user.two_factor_confirmed_at);
    assert_eq!(recovery_codes(&after), recovery_codes(&user));

    Ok(())
}

#[laravel::test(app = smtp)]
async fn confirm_with_a_valid_code_turns_two_factor_on_and_returns_recovery_codes(
    app: Application,
) -> laravel::Result<()> {
    let mail = mail::fake();
    let user = create_user().await?;
    app.post("/api/me/two-factor").acting_as(&user).await.assert_ok();
    let user = User::find_or_fail(user.id).await?;

    let response = app
        .post("/api/me/two-factor/confirm")
        .acting_as(&user)
        .json(json!({ "code": current_code(&user) }))
        .await;
    response.assert_ok();
    let codes: Vec<String> = serde_json::from_value(response.json()["recovery_codes"].clone()).unwrap();
    assert_eq!(codes.len(), 8);

    let user = User::find_or_fail(user.id).await?;
    assert!(user.has_two_factor_enabled());
    assert_eq!(recovery_codes(&user), Some(codes));
    mail.assert_queued_where::<TwoFactorEnabled>(|queued| queued.has_to("koel@koel.dev"));

    Ok(())
}

#[laravel::test]
async fn confirm_with_an_invalid_code_is_unprocessable(app: Application) -> laravel::Result<()> {
    let user = create_user().await?;
    app.post("/api/me/two-factor").acting_as(&user).await.assert_ok();

    app.post("/api/me/two-factor/confirm")
        .acting_as(&user)
        .json(json!({ "code": "000000" }))
        .await
        .assert_unprocessable()
        .assert_json(json!({ "message": "Invalid code." }));
    app.post("/api/me/two-factor/confirm")
        .acting_as(&user)
        .json(json!({}))
        .await
        .assert_unprocessable()
        .assert_json(json!({ "message": "The code field is required.", "errors": { "code": ["The code field is required."] } }));

    assert!(!User::find_or_fail(user.id).await?.has_two_factor_enabled());

    Ok(())
}

#[laravel::test]
async fn login_into_a_two_factor_account_requires_two_factor(app: Application) -> laravel::Result<()> {
    let user = create_user_with_two_factor_enabled().await?;

    let token = login_token(&app).await;
    assert_eq!(token.len(), 32);
    assert_eq!(app::models::PersonalAccessToken::of(&user).get().await?.len(), 0);

    Ok(())
}

#[laravel::test]
async fn challenge_with_a_valid_code_mints_a_token(app: Application) -> laravel::Result<()> {
    let user = create_user_with_two_factor_enabled().await?;
    let login_token = login_token(&app).await;

    let response = app
        .post("/api/me/two-factor-challenge")
        .json(json!({ "login_token": login_token, "code": current_code(&user) }))
        .await;
    response.assert_ok();
    let token = response.json()["token"].as_str().unwrap().to_owned();
    assert!(response.json()["audio-token"].is_string());
    app.get("/api/me").token(&token).await.assert_ok();

    Ok(())
}

#[laravel::test]
async fn challenge_with_a_recovery_code_mints_a_token_and_consumes_it(app: Application) -> laravel::Result<()> {
    let user = create_user_with_two_factor_enabled().await?;
    let recovery_code = recovery_codes(&user).unwrap()[0].clone();

    let first = login_token(&app).await;
    app.post("/api/me/two-factor-challenge")
        .json(json!({ "login_token": first, "code": recovery_code }))
        .await
        .assert_ok();
    assert_eq!(recovery_codes(&User::find_or_fail(user.id).await?).unwrap().len(), 7);

    let second = login_token(&app).await;
    app.post("/api/me/two-factor-challenge")
        .json(json!({ "login_token": second, "code": recovery_code }))
        .await
        .assert_unauthorized()
        .assert_json(json!({ "message": "Invalid credentials" }));

    Ok(())
}

#[laravel::test]
async fn challenge_with_an_invalid_code_fails_without_consuming_the_login_token(
    app: Application,
) -> laravel::Result<()> {
    let user = create_user_with_two_factor_enabled().await?;
    let login_token = login_token(&app).await;

    app.post("/api/me/two-factor-challenge")
        .json(json!({ "login_token": login_token, "code": "000000" }))
        .await
        .assert_unauthorized();

    // The login token survives an invalid attempt, so the user can retry, but works only once.
    let challenge = json!({ "login_token": login_token, "code": current_code(&user) });
    app.post("/api/me/two-factor-challenge").json(challenge.clone()).await.assert_ok();
    assert!(authentication_service::two_factor_login_user(&login_token).await?.is_none());

    Ok(())
}

#[laravel::test]
async fn challenge_refuses_a_user_being_deleted(app: Application) -> laravel::Result<()> {
    let mut user = create_user_with_two_factor_enabled().await?;
    let login_token = login_token(&app).await;
    update!(user { deletion_requested_at: Some(now()) }).await?;

    app.post("/api/me/two-factor-challenge")
        .json(json!({ "login_token": login_token, "code": current_code(&user) }))
        .await
        .assert_unauthorized()
        .assert_json(json!({ "error": "Unauthenticated." }));

    Ok(())
}

#[laravel::test(app = smtp)]
async fn disable_with_a_valid_code_clears_every_field(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let user = create_user_with_two_factor_enabled().await?;

    app.delete("/api/me/two-factor")
        .acting_as(&user)
        .json(json!({ "code": current_code(&user) }))
        .await
        .assert_no_content();

    let user = User::find_or_fail(user.id).await?;
    assert!(user.two_factor_secret.is_none());
    assert!(user.two_factor_recovery_codes.is_none());
    assert!(user.two_factor_confirmed_at.is_none());
    mail.assert_queued_where::<TwoFactorDisabled>(|queued| queued.has_to("koel@koel.dev"));

    Ok(())
}

#[laravel::test]
async fn regenerating_recovery_codes_replaces_the_old_ones(app: Application) -> laravel::Result<()> {
    let user = create_user_with_two_factor_enabled().await?;
    let old = recovery_codes(&user).unwrap();

    let response = app
        .post("/api/me/two-factor/recovery-codes")
        .acting_as(&user)
        .json(json!({ "code": current_code(&user) }))
        .await;
    response.assert_ok();
    let new: Vec<String> = serde_json::from_value(response.json()["recovery_codes"].clone()).unwrap();
    assert_eq!(new.len(), 8);
    assert_ne!(new, old);
    assert_eq!(recovery_codes(&User::find_or_fail(user.id).await?), Some(new));

    Ok(())
}

#[laravel::test(app = demo)]
async fn two_factor_setup_is_disabled_in_demo(app: Application) -> laravel::Result<()> {
    let user = create_user().await?;

    for endpoint in ["/api/me/two-factor", "/api/me/two-factor/confirm", "/api/me/two-factor/recovery-codes"] {
        app.post(endpoint)
            .acting_as(&user)
            .json(json!({ "code": "123456" }))
            .await
            .assert_forbidden();
    }
    assert!(User::find_or_fail(user.id).await?.two_factor_secret.is_none());

    Ok(())
}

/// TwoFactorAuthenticatorTest's recovery-code cases: a TOTP miss falls back to the recovery codes,
/// which match with or without their spaces and are used up; a user without a secret is only
/// checked against them.
#[laravel::test]
async fn verify_falls_back_to_recovery_codes(_app: Application) -> laravel::Result<()> {
    let (a, b, c) = (
        "AAAA BBBB CCCC DDDD EEEE FFFF GGGG HHHH",
        "IIII JJJJ KKKK LLLL MMMM NNNN OOOO PPPP",
        "QQQQ RRRR SSSS TTTT UUUU VVVV WWWW XXXX",
    );
    let mut user = create_user().await?;
    update!(user {
        two_factor_secret: Some("SECRET".to_owned()),
        two_factor_recovery_codes: Some(vec![a.to_owned(), b.to_owned(), c.to_owned()]),
    })
    .await?;

    assert!(two_factor::verify(&mut user, b).await?);
    assert_eq!(recovery_codes(&User::find_or_fail(user.id).await?), Some(vec![a.to_owned(), c.to_owned()]));

    assert!(two_factor::verify(&mut user, "QQQQRRRRSSSSTTTTUUUUVVVVWWWWXXXX").await?);
    assert!(!two_factor::verify(&mut user, "WRONG").await?);
    assert!(!two_factor::verify(&mut user, &a.to_lowercase()).await?);
    assert_eq!(recovery_codes(&User::find_or_fail(user.id).await?), Some(vec![a.to_owned()]));

    let mut without_secret = create!(User {
        organization_id: &user.organization_id,
        name: "No Secret",
        email: "no-secret@koel.dev",
        password: "secret",
    })
    .await?;
    assert!(!two_factor::verify(&mut without_secret, "123456").await?);

    Ok(())
}

fn legacy_script() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/two_factor/legacy.php")
}

fn php_json(shared: &SharedDatabase, args: &[&str]) -> Value {
    serde_json::from_str(&shared.php(&legacy_script(), args, "")).unwrap()
}

/// A secret and recovery codes PHP enrolled verify in Rust, through the challenge route.
#[laravel::test]
async fn rust_accepts_two_factor_php_enrolled(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_two_factor_php_enrolled") else {
        return Ok(());
    };
    let php = php_json(&shared, &["enroll", "admin@koel.test"]);
    let php_codes: Vec<String> = serde_json::from_value(php["recovery_codes"].clone()).unwrap();

    let rust = shared.app();
    rust.scope(async || {
        let user = User::first_where(User::email.eq("admin@koel.test")).await?.unwrap();
        assert_eq!(user.two_factor_secret.as_deref().map(String::as_str), php["secret"].as_str());
        assert_eq!(recovery_codes(&user).as_ref(), Some(&php_codes));
        assert!(user.has_two_factor_enabled());

        let token = authentication_service::generate_two_factor_login_token(&user).await?;
        rust.post("/api/me/two-factor-challenge")
            .json(json!({ "login_token": token, "code": current_code(&user) }))
            .await
            .assert_ok();
        let token = authentication_service::generate_two_factor_login_token(&user).await?;
        rust.post("/api/me/two-factor-challenge")
            .json(json!({ "login_token": token, "code": php_codes[3].replace(' ', "") }))
            .await
            .assert_ok();
        let left = recovery_codes(&User::find_or_fail(user.id).await?).unwrap();
        assert_eq!(left, [&php_codes[..3], &php_codes[4..]].concat());

        Ok::<_, laravel::Error>(())
    })
    .await?;

    Ok(())
}

/// A user Rust enrolled signs in on PHP's challenge route, with a TOTP code and a recovery code.
#[laravel::test]
async fn php_accepts_two_factor_rust_enrolled(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_two_factor_rust_enrolled") else {
        return Ok(());
    };
    let user = shared
        .app()
        .scope(async || {
            let mut user = User::first_where(User::email.eq("admin@koel.test")).await?.unwrap();
            two_factor::enroll(&mut user).await?;
            two_factor::confirm(&mut user, two_factor::generate_recovery_codes()).await?;
            User::find_or_fail(user.id).await
        })
        .await?;
    let codes = recovery_codes(&user).unwrap();

    let wrong = php_json(&shared, &["challenge", "admin@koel.test", "000000"]);
    assert_eq!(wrong["status"], 401);

    let totp = php_json(&shared, &["challenge", "admin@koel.test", &current_code(&user)]);
    assert_eq!((&totp["status"], &totp["signed_in"]), (&json!(200), &json!(true)));

    let recovery = php_json(&shared, &["challenge", "admin@koel.test", &codes[0]]);
    assert_eq!((&recovery["status"], &recovery["signed_in"]), (&json!(200), &json!(true)));
    assert_eq!(recovery["recovery_codes"], json!(codes[1..]));

    Ok(())
}
