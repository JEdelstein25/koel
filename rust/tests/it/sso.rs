//! Google and OpenID Connect sign-in: tests/Feature/KoelPlus/SSO/GoogleTest.php and
//! OpenIDConnectTest.php, run through the real redirect and callback against faked provider
//! endpoints, plus the state check, the Plus gate, the two-factor challenge that follows a callback,
//! and the callback page against PHP's Blade view.

use std::sync::Arc;

use app::models::{Organization, Role, User, now};
use app::enums::Edition;
use app::services::license::LicenseStatus;
use app::services::two_factor_authenticator as two_factor;
use laravel::http::client;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const OIDC_ISSUER: &str = "https://oidc.koel.test";

fn sso() -> Application {
    app::testing::configure()
        .with_env("SSO_GOOGLE_CLIENT_ID", "google-client")
        .with_env("SSO_GOOGLE_CLIENT_SECRET", "google-secret")
        .with_env("SSO_OIDC_ISSUER", OIDC_ISSUER)
        .with_env("SSO_OIDC_CLIENT_ID", "oidc-client")
        .with_env("SSO_OIDC_CLIENT_SECRET", "oidc-secret")
        .create()
}

fn sso_with_hosted_domain() -> Application {
    app::testing::configure()
        .with_env("SSO_GOOGLE_CLIENT_ID", "google-client")
        .with_env("SSO_GOOGLE_CLIENT_SECRET", "google-secret")
        .with_env("SSO_GOOGLE_HOSTED_DOMAIN", "iron.com")
        .create()
}

fn plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

/// Google's token and user info endpoints, answering with these claims.
fn fake_google(claims: Value) -> client::HttpFake {
    client::fake()
        .with("www.googleapis.com/oauth2/v4/token", json!({ "access_token": "google-access" }))
        .with("www.googleapis.com/oauth2/v3/userinfo*", claims)
        .prevent_stray_requests()
}

/// The OpenID Connect provider's discovery document, token and user info endpoints.
fn fake_oidc(claims: Value) -> client::HttpFake {
    client::fake()
        .with(
            "oidc.koel.test/.well-known/openid-configuration",
            json!({
                "issuer": OIDC_ISSUER,
                "authorization_endpoint": format!("{OIDC_ISSUER}/authorize"),
                "token_endpoint": format!("{OIDC_ISSUER}/token"),
                "userinfo_endpoint": format!("{OIDC_ISSUER}/userinfo"),
            }),
        )
        .with("oidc.koel.test/token", json!({ "access_token": "oidc-access" }))
        .with("oidc.koel.test/userinfo", claims)
        .prevent_stray_requests()
}

fn bruce(id: &str) -> Value {
    json!({
        "sub": id,
        "email": "bruce@iron.com",
        "email_verified": true,
        "name": "Bruce Dickinson",
        "picture": "https://lh3.googleusercontent.com/a/vatar",
    })
}

async fn create_user(email: &str, sso: Option<(&str, &str)>) -> laravel::Result<User> {
    let organization = Organization::default_organization().await?;
    let user = create!(User {
        organization_id: &organization.id,
        name: "Existing",
        email: email,
        password: "secret",
        sso_provider: sso.map(|(provider, _)| provider.to_owned()),
        sso_id: sso.map(|(_, id)| id.to_owned()),
    })
    .await?;

    User::find_or_fail(user.id).await
}

/// Follows the redirect, then calls back with the state it named and the session it started.
async fn sign_in(app: &Application, provider: &str) -> TestResponse {
    let redirect = app.get(format!("/auth/{provider}/redirect")).await;
    redirect.assert_status(302);
    let location = redirect.header("location").unwrap().to_owned();
    let state = location.split("state=").nth(1).unwrap().split('&').next().unwrap().to_owned();

    app.get(format!("/auth/{provider}/callback?code=the-code&state={state}"))
        .with_cookies_from(&redirect)
        .await
}

/// The login response the callback page hands to its opener.
fn login_response(response: &TestResponse) -> Value {
    let page = response.text();
    let json = page
        .split("postMessage(")
        .nth(1)
        .and_then(|rest| rest.split(", window.location.origin)").next())
        .unwrap();

    serde_json::from_str(json).unwrap()
}

fn assert_issues_token(response: &TestResponse) {
    response.assert_ok();
    let login = login_response(response);
    assert!(login["token"].is_string() && login["audio-token"].is_string(), "{login}");
}

async fn find_bruce() -> laravel::Result<User> {
    Ok(User::query()
        .filter(User::email.eq("bruce@iron.com"))
        .first()
        .await?
        .expect("bruce exists"))
}

#[laravel::test(app = sso)]
async fn google_callback_with_new_user(app: Application) -> laravel::Result<()> {
    plus(&app);
    let _http = fake_google(bruce("google-1"));

    assert_issues_token(&sign_in(&app, "google").await);

    let user = find_bruce().await?;
    assert_eq!(user.name, "Bruce Dickinson");
    assert_eq!(user.sso_provider.as_deref(), Some("Google"));
    assert_eq!(user.sso_id.as_deref(), Some("google-1"));
    assert_eq!(user.avatar.as_deref(), Some("https://lh3.googleusercontent.com/a/vatar"));
    assert!(user.password.is_none());
    assert_eq!(user.role().await?, Role::User);
    assert!(user.subsonic_api_key.is_some());
    Ok(())
}

#[laravel::test(app = sso)]
async fn google_callback_with_existing_email(app: Application) -> laravel::Result<()> {
    plus(&app);
    let existing = create_user("bruce@iron.com", None).await?;
    let _http = fake_google(bruce("google-1"));

    assert_issues_token(&sign_in(&app, "google").await);

    let user = find_bruce().await?;
    assert_eq!(user.id, existing.id);
    // Linked to the account, keeping its name.
    assert_eq!(user.name, "Existing");
    assert_eq!((user.sso_provider.as_deref(), user.sso_id.as_deref()), (Some("Google"), Some("google-1")));
    assert_eq!(User::query().filter(User::email.eq("bruce@iron.com")).count().await?, 1);
    Ok(())
}

#[laravel::test(app = sso)]
async fn google_callback_with_existing_sso_user(app: Application) -> laravel::Result<()> {
    plus(&app);
    // The SSO ID wins over the email, which the provider may have changed.
    let existing = create_user("old@iron.com", Some(("Google", "123"))).await?;
    let _http = fake_google(bruce("123"));

    assert_issues_token(&sign_in(&app, "google").await);

    let user = User::find_or_fail(existing.id).await?;
    assert_eq!(user.email, "old@iron.com");
    assert_eq!(user.avatar.as_deref(), Some("https://lh3.googleusercontent.com/a/vatar"));
    Ok(())
}

#[laravel::test(app = sso)]
async fn google_callback_asks_for_the_two_factor_code(app: Application) -> laravel::Result<()> {
    plus(&app);
    let mut user = create_user("bruce@iron.com", Some(("Google", "123"))).await?;
    two_factor::enroll(&mut user).await?;
    two_factor::confirm(&mut user, two_factor::generate_recovery_codes()).await?;
    let user = User::find_or_fail(user.id).await?;
    let _http = fake_google(bruce("123"));

    let response = sign_in(&app, "google").await;
    response.assert_ok();
    let login = login_response(&response);
    assert_eq!(login["two_factor"], true);
    assert!(login.get("token").is_none());

    // The login token is Rust's, so the challenge finishes the sign-in here.
    let unix_time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let code = two_factor::code(user.two_factor_secret.as_deref().unwrap(), unix_time as i64).unwrap();
    let challenge = app
        .post("/api/me/two-factor-challenge")
        .json(json!({ "login_token": login["login_token"], "code": code }))
        .await;
    challenge.assert_ok();
    assert!(challenge.json()["token"].is_string());
    Ok(())
}

#[laravel::test(app = sso)]
async fn oidc_callback_with_new_user(app: Application) -> laravel::Result<()> {
    plus(&app);
    let _http = fake_oidc(json!({ "sub": "oidc-1", "email": "bruce@iron.com", "email_verified": true, "preferred_username": "bruce" }));

    assert_issues_token(&sign_in(&app, "oidc").await);

    let user = find_bruce().await?;
    // No `name` claim: the preferred username, as PHP's mapping falls back.
    assert_eq!(user.name, "bruce");
    assert_eq!((user.sso_provider.as_deref(), user.sso_id.as_deref()), (Some("OpenID Connect"), Some("oidc-1")));
    assert!(user.avatar.is_none());
    Ok(())
}

#[laravel::test(app = sso)]
async fn oidc_callback_with_existing_email_and_sso_user(app: Application) -> laravel::Result<()> {
    plus(&app);
    let by_email = create_user("bruce@iron.com", None).await?;
    let by_sso = create_user("steve@iron.com", Some(("OpenID Connect", "123"))).await?;

    {
        let _http = fake_oidc(bruce("oidc-1"));
        assert_issues_token(&sign_in(&app, "oidc").await);
        assert_eq!(User::find_or_fail(by_email.id).await?.sso_id.as_deref(), Some("oidc-1"));
    }

    let _http = fake_oidc(json!({ "sub": "123", "email": "steve@iron.com", "email_verified": true, "name": "Steve" }));
    assert_issues_token(&sign_in(&app, "oidc").await);
    assert_eq!(User::find_or_fail(by_sso.id).await?.name, "Existing");
    Ok(())
}

#[laravel::test(app = sso)]
async fn oidc_callback_asks_for_the_two_factor_code(app: Application) -> laravel::Result<()> {
    plus(&app);
    let mut user = create_user("bruce@iron.com", Some(("OpenID Connect", "123"))).await?;
    two_factor::enroll(&mut user).await?;
    two_factor::confirm(&mut user, two_factor::generate_recovery_codes()).await?;
    let _http = fake_oidc(bruce("123"));

    let login = login_response(&sign_in(&app, "oidc").await);
    assert_eq!(login["two_factor"], true);
    assert!(login["login_token"].is_string() && login.get("token").is_none());
    Ok(())
}

#[laravel::test(app = sso)]
async fn oidc_callback_refuses_an_unverified_email(app: Application) -> laravel::Result<()> {
    plus(&app);
    let _http = fake_oidc(json!({ "sub": "oidc-1", "email": "bruce@iron.com", "email_verified": false, "name": "B" }));

    sign_in(&app, "oidc").await.assert_status(500);
    assert_eq!(User::query().filter(User::email.eq("bruce@iron.com")).count().await?, 0);
    Ok(())
}

#[laravel::test(app = sso)]
async fn callback_accepts_an_invitation(app: Application) -> laravel::Result<()> {
    plus(&app);
    let organization = Organization::default_organization().await?;
    let invited = create!(User {
        organization_id: &organization.id,
        name: "Invited",
        email: "bruce@iron.com",
        invitation_token: Some("invitation".to_owned()),
        invited_at: Some(now()),
        avatar: Some("custom.webp".to_owned()),
    })
    .await?;
    let _http = fake_google(bruce("google-1"));

    assert_issues_token(&sign_in(&app, "google").await);

    let user = User::find_or_fail(invited.id).await?;
    assert_eq!(user.name, "Bruce Dickinson");
    assert!(user.invitation_token.is_none() && user.invitation_accepted_at.is_some());
    // A custom avatar stays.
    assert_eq!(user.avatar.as_deref(), Some("custom.webp"));
    Ok(())
}

#[laravel::test(app = sso)]
async fn callback_needs_the_sessions_state_once(app: Application) -> laravel::Result<()> {
    plus(&app);
    let _http = fake_google(bruce("google-1"));

    // No session at all.
    app.get("/auth/google/callback?code=the-code&state=anything").await.assert_status(500);

    let redirect = app.get("/auth/google/redirect").await;
    let location = redirect.header("location").unwrap().to_owned();
    let state = location.split("state=").nth(1).unwrap().split('&').next().unwrap().to_owned();
    app.get("/auth/google/callback?code=the-code&state=wrong")
        .with_cookies_from(&redirect)
        .await
        .assert_status(500);

    let first = app
        .get(format!("/auth/google/callback?code=the-code&state={state}"))
        .with_cookies_from(&redirect)
        .await;
    first.assert_ok();
    // The callback pulled the state out of the session it sent back.
    app.get(format!("/auth/google/callback?code=the-code&state={state}"))
        .with_cookies_from(&first)
        .await
        .assert_status(500);
    assert_eq!(User::query().filter(User::email.eq("bruce@iron.com")).count().await?, 1);
    Ok(())
}

#[laravel::test(app = sso)]
async fn callbacks_are_plus_only(app: Application) -> laravel::Result<()> {
    let _http = fake_google(bruce("google-1"));

    // The redirects aren't gated, as in PHP.
    app.get("/auth/google/redirect").await.assert_status(302);
    app.get("/auth/google/callback?code=the-code&state=x").await.assert_not_found();
    app.get("/auth/oidc/callback?code=the-code&state=x").await.assert_not_found();
    Ok(())
}

#[laravel::test(app = sso)]
async fn redirects_name_the_client_callback_scopes_and_state_as_socialite_does(app: Application) -> laravel::Result<()> {
    let _http = fake_oidc(json!({}));

    let google = app.get("/auth/google/redirect").await;
    let location = google.header("location").unwrap();
    let (base, state) = location.rsplit_once("&state=").unwrap();
    let callback = app::http::url("/auth/google/callback").replace(':', "%3A").replace('/', "%2F");
    assert_eq!(
        base,
        format!("https://accounts.google.com/o/oauth2/auth?client_id=google-client&redirect_uri={callback}&scope=openid+profile+email&response_type=code")
    );
    assert!(state.len() == 40 && state.chars().all(|c| c.is_ascii_alphanumeric()));

    let oidc = app.get("/auth/oidc/redirect").await;
    let callback = app::http::url("/auth/oidc/callback").replace(':', "%3A").replace('/', "%2F");
    assert!(oidc.header("location").unwrap().starts_with(&format!(
        "https://oidc.koel.test/authorize?client_id=oidc-client&redirect_uri={callback}&scope=openid+email+profile&response_type=code&state="
    )));
    Ok(())
}

#[laravel::test(app = sso_with_hosted_domain)]
async fn google_keeps_to_the_hosted_domain(app: Application) -> laravel::Result<()> {
    plus(&app);

    let redirect = app.get("/auth/google/redirect").await;
    assert!(redirect.header("location").unwrap().ends_with("&hd=iron.com"));

    {
        let _http = fake_google(bruce("google-1"));
        sign_in(&app, "google").await.assert_forbidden();
    }

    let _http = fake_google(json!({ "sub": "google-1", "email": "bruce@iron.com", "name": "Bruce", "hd": "iron.com" }));
    assert_issues_token(&sign_in(&app, "google").await);
    Ok(())
}

#[laravel::test(app = sso)]
async fn callback_page_is_phps_view(app: Application) -> laravel::Result<()> {
    plus(&app);
    let _http = fake_google(bruce("google-1"));

    let response = sign_in(&app, "google").await;
    response.assert_ok();

    let Some(legacy) = app::testing::legacy_php() else {
        return Ok(());
    };
    // PHP renders the same login response into the same page.
    let login = serde_json::to_string(&login_response(&response))?;
    let output = std::process::Command::new("php")
        .args([
            "artisan",
            "tinker",
            "--execute",
            // json_encode, because tinker trims the trailing newline the view ends with.
            &format!("echo json_encode(view('sso-callback', ['loginResponse' => json_decode('{login}', true)])->render());"),
        ])
        .current_dir(legacy)
        .output()?;
    assert_eq!(serde_json::from_slice::<String>(&output.stdout)?, response.text());
    Ok(())
}
