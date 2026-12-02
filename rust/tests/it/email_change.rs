//! A user's own email change: tests/Feature/EmailChangeTest.php and
//! tests/Unit/Services/EmailChangeServiceTest.php.
//!
//! EmailChangeTest's admin change (`PUT api/users/{user}`) belongs to the user management routes,
//! which aren't on Rust yet; `notify_an_admins_change_to_both_addresses` checks the notices that
//! route sends through the service.

use app::mail::users::{ConfirmEmailChange, EmailChangeRequested, EmailChanged};
use app::models::{Organization, User};
use app::hooks::{self, DEFAULT_PRIORITY, Filter};
use app::services::{email_change_service, token_manager};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use laravel::mail;
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use serde_json::json;

/// EmailChangeTest's `mail.default = smtp` with mail faked; queued jobs run inline.
fn with_mailer() -> Application {
    app::testing::configure()
        .with_envs([("MAIL_MAILER", "smtp"), ("QUEUE_CONNECTION", "sync")])
        .create()
}

fn without_mailer() -> Application {
    app::testing::configure().with_env("MAIL_MAILER", "log").create()
}

async fn create_user(email: &str) -> laravel::Result<User> {
    create!(User {
        organization_id: Organization::default_organization().await?.id,
        name: "Alice",
        email,
        password: "secret-password",
    })
    .await
}

async fn reload(user: &User) -> laravel::Result<User> {
    User::find_or_fail(user.id).await
}

/// Asks for the change through `PUT api/me` and returns the API path of the link mailed to the new
/// address, as the Vue app decodes it: `api/` plus the base64 after `email-change/`.
async fn request_email_change(
    app: &Application,
    mail: &mail::MailFake,
    user: &User,
    new_email: &str,
) -> laravel::Result<String> {
    let token = token_manager::create_token(user, &["*"]).await?.plain_text_token;
    app.put("/api/me")
        .token(token)
        .json(json!({ "name": user.name, "email": new_email }))
        .await
        .assert_ok();

    let url = mail
        .queued::<ConfirmEmailChange>()
        .into_iter()
        .filter(|queued| queued.has_to(new_email))
        .last()
        .map(|queued| queued.mailable().url.clone())
        .expect("a confirmation mailed to the new address");
    let encoded = url.split_once("email-change/").expect("the client's email-change page").1;

    Ok(format!("/api/{}", String::from_utf8(STANDARD.decode(encoded)?)?))
}

#[laravel::test(app = with_mailer)]
async fn keep_the_old_email_until_the_new_one_is_confirmed(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let user = create_user("old@koel.test").await?;

    let link = request_email_change(&app, &mail, &user, "new@koel.test").await?;

    assert_eq!(reload(&user).await?.email, "old@koel.test");
    mail.assert_queued_where::<EmailChangeRequested>(|queued| {
        queued.has_to("old@koel.test") && queued.mailable().new_email == "new@koel.test"
    });
    // PHP's relative signed route: the parameters sorted by name, then the signature.
    let public_id = user.public_id.clone().unwrap_or_default();
    let prefix = format!("/api/email-change/confirm/{public_id}?current=");
    assert!(link.starts_with(&prefix), "{link}");
    assert!(link.contains("&email=new%40koel.test&expires="), "{link}");
    Ok(())
}

#[laravel::test(app = without_mailer)]
async fn change_the_email_right_away_without_mail(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let user = create_user("old@koel.test").await?;
    let token = token_manager::create_token(&user, &["*"]).await?.plain_text_token;

    app.put("/api/me")
        .token(token)
        .json(json!({ "name": user.name, "email": "new@koel.test" }))
        .await
        .assert_ok();

    assert_eq!(reload(&user).await?.email, "new@koel.test");
    mail.assert_nothing_sent();
    Ok(())
}

#[laravel::test(app = with_mailer)]
async fn change_the_email_with_the_confirmation_link(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let user = create_user("old@koel.test").await?;
    let link = request_email_change(&app, &mail, &user, "new@koel.test").await?;

    app.post(&link).json(json!({})).await.assert_no_content();

    assert_eq!(reload(&user).await?.email, "new@koel.test");
    Ok(())
}

#[laravel::test(app = with_mailer)]
async fn never_change_the_email_when_the_link_is_merely_opened(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let user = create_user("old@koel.test").await?;
    let link = request_email_change(&app, &mail, &user, "new@koel.test").await?;

    // Rust has only the POST route, so a GET goes to PHP, which isn't running here.
    assert!(!app.get(&link).await.status().is_success());

    assert_eq!(reload(&user).await?.email, "old@koel.test");
    Ok(())
}

#[laravel::test(app = with_mailer)]
async fn refuse_the_change_once_the_account_uses_single_sign_on(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let mut user = create_user("old@koel.test").await?;
    let link = request_email_change(&app, &mail, &user, "new@koel.test").await?;
    update!(user {
        sso_provider: "Google",
        sso_id: "123",
    })
    .await?;

    app.post(&link).json(json!({})).await.assert_forbidden();

    assert_eq!(reload(&user).await?.email, "old@koel.test");
    Ok(())
}

#[laravel::test(app = with_mailer)]
async fn refuse_a_tampered_link(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let user = create_user("old@koel.test").await?;
    let link = request_email_change(&app, &mail, &user, "new@koel.test").await?;

    let response = app
        .post(link.replace("new%40koel.test", "attacker%40koel.test"))
        .json(json!({}))
        .await;

    response.assert_forbidden();
    assert_eq!(response.json()["message"], "Invalid signature.");
    assert_eq!(reload(&user).await?.email, "old@koel.test");
    Ok(())
}

#[laravel::test(app = with_mailer)]
async fn ignore_an_address_sent_outside_the_signed_link(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let user = create_user("old@koel.test").await?;
    let link = request_email_change(&app, &mail, &user, "new@koel.test").await?;

    app.post(&link)
        .json(json!({ "email": "unconfirmed@koel.test" }))
        .await
        .assert_no_content();

    assert_eq!(reload(&user).await?.email, "new@koel.test");
    Ok(())
}

#[laravel::test(app = with_mailer)]
async fn refuse_an_expired_link(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let user = create_user("old@koel.test").await?;
    let link = request_email_change(&app, &mail, &user, "new@koel.test").await?;

    app.travel(25.hours());

    app.post(&link).json(json!({})).await.assert_forbidden();
    assert_eq!(reload(&user).await?.email, "old@koel.test");
    Ok(())
}

#[laravel::test(app = with_mailer)]
async fn refuse_a_link_sent_before_the_email_changed_again(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let user = create_user("old@koel.test").await?;
    let first_link = request_email_change(&app, &mail, &user, "first@koel.test").await?;
    let second_link = request_email_change(&app, &mail, &user, "second@koel.test").await?;

    app.post(&second_link).json(json!({})).await.assert_no_content();
    app.post(&first_link).json(json!({})).await.assert_forbidden();

    assert_eq!(reload(&user).await?.email, "second@koel.test");
    Ok(())
}

#[laravel::test(app = with_mailer)]
async fn refuse_an_older_link_once_a_newer_one_was_sent(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let user = create_user("old@koel.test").await?;
    let first_link = request_email_change(&app, &mail, &user, "typo@koel.test").await?;
    let second_link = request_email_change(&app, &mail, &user, "fixed@koel.test").await?;

    app.post(&first_link).json(json!({})).await.assert_forbidden();
    assert_eq!(reload(&user).await?.email, "old@koel.test");

    app.post(&second_link).json(json!({})).await.assert_no_content();
    assert_eq!(reload(&user).await?.email, "fixed@koel.test");
    Ok(())
}

#[laravel::test(app = with_mailer)]
async fn refuse_an_address_another_account_took_meanwhile(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let user = create_user("old@koel.test").await?;
    let link = request_email_change(&app, &mail, &user, "new@koel.test").await?;
    create_user("new@koel.test").await?;

    app.post(&link).json(json!({})).await.assert_status(409);

    assert_eq!(reload(&user).await?.email, "old@koel.test");
    Ok(())
}

#[laravel::test(app = with_mailer)]
async fn refuse_a_link_of_another_user(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let user = create_user("old@koel.test").await?;
    let link = request_email_change(&app, &mail, &user, "new@koel.test").await?;
    let public_id = user.public_id.clone().unwrap_or_default();

    app.post(link.replace(&public_id, "00000000-0000-0000-0000-000000000000"))
        .json(json!({}))
        .await
        .assert_not_found();
    Ok(())
}

#[laravel::test(app = with_mailer)]
async fn notify_an_admins_change_to_both_addresses(_app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let user = create_user("new@koel.test").await?;

    email_change_service::notify_change(&user, "old@koel.test").await?;

    mail.assert_not_sent::<ConfirmEmailChange>();
    mail.assert_queued_where::<EmailChanged>(|queued| queued.has_to("old@koel.test"));
    mail.assert_queued_where::<EmailChanged>(|queued| {
        queued.has_to("new@koel.test") && queued.mailable().new_email == "new@koel.test"
    });
    Ok(())
}

/// PHP's `Filter::EMAIL_CHANGE_URL`, given the client URL and the user.
#[laravel::test(app = with_mailer)]
async fn let_plugins_change_the_confirmation_url(app: Application) -> laravel::Result<()> {
    hooks::add_filter(Filter::EMAIL_CHANGE_URL, DEFAULT_PRIORITY, |url: String, user: &User| {
        format!("https://plugin.koel.test/confirm?for={}&was={url}", user.email)
    })
    .await?;
    let mail = mail::fake();
    let user = create_user("old@koel.test").await?;
    let token = token_manager::create_token(&user, &["*"]).await?.plain_text_token;

    app.put("/api/me")
        .token(token)
        .json(json!({ "name": user.name, "email": "new@koel.test" }))
        .await
        .assert_ok();

    mail.assert_queued_where::<ConfirmEmailChange>(|queued| {
        queued.has_to("new@koel.test")
            && queued
                .mailable()
                .url
                .starts_with("https://plugin.koel.test/confirm?for=old@koel.test&was=http://")
            && queued.mailable().url.contains("email-change/")
    });
    Ok(())
}

// EmailChangeServiceTest

#[laravel::test(app = with_mailer)]
async fn require_confirmation_for_a_new_email_when_mail_is_configured(_app: Application) -> laravel::Result<()> {
    let user = create_user("old@koel.test").await?;

    assert!(email_change_service::requires_confirmation(&user, "new@koel.test"));
    Ok(())
}

#[laravel::test(app = with_mailer)]
async fn skip_confirmation_when_the_email_stays_the_same(_app: Application) -> laravel::Result<()> {
    let user = create_user("old@koel.test").await?;

    assert!(!email_change_service::requires_confirmation(&user, "old@koel.test"));
    Ok(())
}

#[laravel::test(app = without_mailer)]
async fn skip_confirmation_without_mail(_app: Application) -> laravel::Result<()> {
    let user = create_user("old@koel.test").await?;

    assert!(!email_change_service::requires_confirmation(&user, "new@koel.test"));
    Ok(())
}

#[laravel::test(app = with_mailer)]
async fn skip_confirmation_for_single_sign_on_users(_app: Application) -> laravel::Result<()> {
    let user = create!(User {
        organization_id: Organization::default_organization().await?.id,
        name: "Alice",
        email: "old@koel.test",
        sso_provider: "Google",
        sso_id: "123",
    })
    .await?;

    assert!(!email_change_service::requires_confirmation(&user, "new@koel.test"));
    Ok(())
}

#[laravel::test(app = without_mailer)]
async fn send_no_change_notice_without_mail(_app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let user = create_user("new@koel.test").await?;

    email_change_service::notify_change(&user, "old@koel.test").await?;

    mail.assert_nothing_sent();
    Ok(())
}
