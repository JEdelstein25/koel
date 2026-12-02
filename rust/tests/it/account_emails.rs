//! The account emails and security notices: tests/Feature/SecurityNoticesTest.php and
//! tests/Feature/KoelPlus/BrandedEmailTest.php, plus each email sent through the `smtp` mailer to
//! Mailpit (SMTP on 127.0.0.1:1025, API on 8025) with PHP's subjects and links.
//!
//! SecurityNoticesTest reaches the notices through the password, user, reset and command routes:
//! the own password change and the reset are asserted in auth.rs and password_reset.rs, an
//! admin's change and the command here, and the other notices through the service directly.

use std::sync::Arc;

use app::enums::Edition;
use app::hooks::{self, DEFAULT_PRIORITY, Filter};
use app::mail::users::{
    ConfirmEmailChange, EmailChangeRequested, EmailChanged, PasswordChanged, ResetPassword, TwoFactorDisabled,
    TwoFactorEnabled, UserInvite,
};
use app::models::{Organization, Setting, User};
use app::services::license::LicenseStatus;
use app::services::{security_notice_service, token_manager};
use laravel::http::client;
use laravel::mail::{self, Mailable};
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const MAILPIT: &str = "http://127.0.0.1:8025/api/v1";

fn app_with_mailer(mailer: &'static str) -> Application {
    app::testing::configure()
        .with_envs([
            ("MAIL_MAILER", mailer),
            ("MAIL_HOST", "127.0.0.1"),
            ("MAIL_PORT", "1025"),
            ("APP_URL", "http://localhost:8100"),
            ("QUEUE_CONNECTION", "sync"),
        ])
        .create()
}

fn smtp_app() -> Application {
    app_with_mailer("smtp")
}

fn log_app() -> Application {
    app_with_mailer("log")
}

async fn create_user(email: &str) -> laravel::Result<User> {
    let organization = Organization::default_organization().await?;

    create!(User {
        organization_id: &organization.id,
        name: "Alice",
        email,
        password: "secret-password",
        ..
    })
    .await
}

async fn create_invitee(inviter: &User) -> laravel::Result<User> {
    create!(User {
        organization_id: &inviter.organization_id,
        name: "",
        email: "invitee@koel.test",
        invitation_token: "tok-123",
        invited_by_id: inviter.id,
        ..
    })
    .await
}

/// Saves a branding for the default organization and makes koel Plus, where it applies.
async fn brand_as_little_bird(app: &Application) -> laravel::Result<()> {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
    let organization = Organization::default_organization().await?;
    Setting::set("branding", json!({ "name": "Little Bird" }), Some(&organization)).await
}

fn html(mailable: impl Mailable) -> laravel::Result<(String, String)> {
    let email = mail::render(mailable)?;
    Ok((email.subject().to_owned(), email.html().unwrap_or_default().to_owned()))
}

#[laravel::test(app = smtp_app)]
async fn notice_a_password_change(_app: Application) -> laravel::Result<()> {
    let user = create_user("alice@koel.test").await?;
    let mail = mail::fake();

    security_notice_service::notify_password_changed(&user).await;

    mail.assert_queued_where::<PasswordChanged>(|queued| {
        queued.has_to("alice@koel.test") && queued.mailable().user.id == user.id
    });
    Ok(())
}

/// SecurityNoticesTest's noticePasswordChangeByAnAdmin and stayQuietWhenAnAdminLeavesThePasswordAlone.
#[laravel::test(app = smtp_app)]
async fn notice_an_admins_password_change_only(app: Application) -> laravel::Result<()> {
    let user = create_user("alice@koel.test").await?;
    let admin = User::factory().admin().create().await?;
    let token = token_manager::create_token(&admin, &["*"]).await?.plain_text_token;
    let path = format!("/api/users/{}", user.public_id.as_deref().unwrap());
    let mail = mail::fake();

    app.put(&path)
        .token(&token)
        .json(json!({ "name": "Someone Else", "email": "alice@koel.test", "role": "user" }))
        .await
        .assert_ok();
    mail.assert_nothing_sent();

    app.put(&path)
        .token(&token)
        .json(json!({ "name": "Alice", "email": "alice@koel.test", "password": "new-secret-1234", "role": "user" }))
        .await
        .assert_ok();
    mail.assert_queued_where::<PasswordChanged>(|queued| {
        queued.has_to("alice@koel.test") && queued.mailable().user.id == user.id
    });
    Ok(())
}

/// SecurityNoticesTest's noticePasswordChangeFromTheCommandLine.
#[laravel::test(app = smtp_app)]
async fn notice_a_password_change_from_the_command_line(app: Application) -> laravel::Result<()> {
    let admin = User::factory().admin().create().await?;
    let mail = mail::fake();

    app.command("koel:admin:change-password")
        .expects_password("Your desired password", "new-password")
        .expects_password("Again, just to be sure", "new-password")
        .await
        .assert_successful();

    mail.assert_queued_where::<PasswordChanged>(|queued| {
        queued.has_to(&admin.email) && queued.mailable().user.id == admin.id
    });
    Ok(())
}

#[laravel::test(app = smtp_app)]
async fn notice_two_factor_changes(_app: Application) -> laravel::Result<()> {
    let user = create_user("alice@koel.test").await?;
    let mail = mail::fake();

    security_notice_service::notify_two_factor_enabled(&user).await;
    security_notice_service::notify_two_factor_disabled(&user).await;

    mail.assert_queued_where::<TwoFactorEnabled>(|queued| {
        queued.has_to("alice@koel.test") && queued.subject() == "Two-factor authentication was turned on"
    });
    mail.assert_queued_where::<TwoFactorDisabled>(|queued| {
        queued.has_to("alice@koel.test") && queued.subject() == "Two-factor authentication was turned off"
    });
    Ok(())
}

#[laravel::test(app = log_app)]
async fn send_nothing_without_a_mailer(_app: Application) -> laravel::Result<()> {
    let user = create_user("alice@koel.test").await?;
    let mail = mail::fake();

    security_notice_service::notify_password_changed(&user).await;
    security_notice_service::notify_two_factor_enabled(&user).await;

    mail.assert_nothing_sent();
    Ok(())
}

#[laravel::test(app = smtp_app)]
async fn report_a_notice_that_cannot_be_queued(_app: Application) -> laravel::Result<()> {
    // An address the mailer refuses fails the queueing; the change that sent the notice goes on.
    let user = create_user("not an address").await?;
    let mail = mail::fake();

    security_notice_service::notify_password_changed(&user).await;

    mail.assert_nothing_sent();
    Ok(())
}

#[laravel::test(app = smtp_app)]
async fn brand_the_invitation(app: Application) -> laravel::Result<()> {
    brand_as_little_bird(&app).await?;
    let inviter = create_user("alice@koel.test").await?;

    let (subject, html) = html(UserInvite::new(create_invitee(&inviter).await?).await?)?;

    assert_eq!(subject, "Invitation to join Little Bird");
    assert!(
        html.contains("Alice has invited you to join them on Little Bird"),
        "{html}"
    );
    let year = laravel::now().year();
    assert!(html.contains(&format!("© {year} Little Bird.")), "{html}");
    Ok(())
}

#[laravel::test(app = smtp_app)]
async fn brand_the_password_reset_email(app: Application) -> laravel::Result<()> {
    brand_as_little_bird(&app).await?;
    let user = create_user("alice@koel.test").await?;

    let (subject, html) = html(ResetPassword::new(user, "reset-token").await?)?;

    assert_eq!(subject, "Reset your Little Bird password");
    assert!(html.contains("your Little Bird account"), "{html}");
    Ok(())
}

#[laravel::test(app = smtp_app)]
async fn brand_the_email_change_emails(app: Application) -> laravel::Result<()> {
    brand_as_little_bird(&app).await?;
    let user = create_user("alice@koel.test").await?;

    for (_, html) in [
        html(ConfirmEmailChange::new(user.clone(), "new@koel.test".into(), "https://koel.test/confirm".into()).await?)?,
        html(EmailChangeRequested::new(user.clone(), "new@koel.test".into()).await?)?,
        html(EmailChanged::new(user, "old@koel.test".into(), "new@koel.test".into()).await?)?,
    ] {
        assert!(html.contains("your Little Bird account"), "{html}");
    }
    Ok(())
}

#[laravel::test(app = smtp_app)]
async fn use_the_app_name_without_branding(_app: Application) -> laravel::Result<()> {
    let user = create_user("alice@koel.test").await?;

    let (subject, html) = html(ResetPassword::new(user, "reset-token").await?)?;

    assert_eq!(subject, "Reset your Koel password");
    assert!(html.contains("your Koel account"), "{html}");
    Ok(())
}

#[laravel::test(app = smtp_app)]
async fn use_the_app_name_on_community_even_with_a_saved_branding(app: Application) -> laravel::Result<()> {
    brand_as_little_bird(&app).await?;
    app.swap_as(Arc::new(Edition::Community) as Arc<dyn LicenseStatus>);
    let inviter = create_user("alice@koel.test").await?;

    let (subject, body) = html(UserInvite::new(create_invitee(&inviter).await?).await?)?;
    assert_eq!(subject, "Invitation to join Koel");
    assert!(body.contains("Alice has invited you to join them on Koel"), "{body}");

    let (subject, body) = html(ResetPassword::new(inviter, "reset-token").await?)?;
    assert_eq!(subject, "Reset your Koel password");
    assert!(body.contains("your Koel account"), "{body}");
    Ok(())
}

/// PHP's `Filter::INVITATION_URL` and `Filter::PASSWORD_RESET_URL`, given the URL and the user.
#[laravel::test(app = smtp_app)]
async fn let_plugins_change_the_invitation_and_reset_urls(_app: Application) -> laravel::Result<()> {
    hooks::add_filter(Filter::INVITATION_URL, DEFAULT_PRIORITY, |url: String, invitee: &User| {
        format!("https://plugin.koel.test/invite?for={}&was={url}", invitee.email)
    })
    .await?;
    hooks::add_filter(Filter::PASSWORD_RESET_URL, DEFAULT_PRIORITY, |url: String, user: &User| {
        format!("https://plugin.koel.test/reset?for={}&was={url}", user.email)
    })
    .await?;
    let inviter = create_user("alice@koel.test").await?;

    let invite = UserInvite::new(create_invitee(&inviter).await?).await?;
    assert_eq!(
        invite.url,
        "https://plugin.koel.test/invite?for=invitee@koel.test&was=http://localhost:8100/#/invitation/accept/tok-123"
    );
    let (_, body) = html(invite)?;
    assert!(body.contains("href=\"https://plugin.koel.test/invite?for=invitee@koel.test"), "{body}");

    let reset = ResetPassword::new(inviter, "reset-token").await?;
    assert!(
        reset
            .url
            .starts_with("https://plugin.koel.test/reset?for=alice@koel.test&was=http://localhost:8100/#/reset-password/"),
        "{}",
        reset.url
    );
    let (_, body) = html(reset)?;
    assert!(body.contains("href=\"https://plugin.koel.test/reset?for=alice@koel.test"), "{body}");
    Ok(())
}

/// Each email, sent to Mailpit, has the subject and links PHP renders for the same data. The
/// expected values come from the legacy app's mailables with `APP_URL=http://localhost:8100`.
#[laravel::test(app = smtp_app)]
async fn each_email_reaches_mailpit_with_php_subjects_and_links(_app: Application) -> laravel::Result<()> {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let to = format!("account-emails-{nonce}@koel.test");
    // PHP's reset link carries base64("admin@koel.dev|reset-token"); this user has that address.
    let user = create!(User {
        organization_id: Organization::default_organization().await?.id,
        name: "Koel",
        email: "admin@koel.dev",
        password: "secret-password",
        ..
    })
    .await?;
    let home = "http://localhost:8100";

    let expected = [
        (
            "Invitation to join Koel",
            vec![home, "http://localhost:8100/#/invitation/accept/tok-123"],
        ),
        (
            "Confirm your new email address",
            vec![home, "https://koel.test/confirm"],
        ),
        ("Your email address is being changed", vec![home]),
        ("Your email address was changed", vec![home]),
        ("Your password was changed", vec![home]),
        ("Two-factor authentication was turned on", vec![home]),
        ("Two-factor authentication was turned off", vec![home]),
        (
            "Reset your Koel password",
            vec![
                home,
                "http://localhost:8100/#/reset-password/YWRtaW5Aa29lbC5kZXZ8cmVzZXQtdG9rZW4=",
            ],
        ),
    ];

    let send = || mail::to(to.as_str());
    send()
        .send(UserInvite::new(create_invitee(&user).await?).await?)
        .await?;
    send()
        .send(ConfirmEmailChange::new(user.clone(), "new@koel.test".into(), "https://koel.test/confirm".into()).await?)
        .await?;
    send()
        .send(EmailChangeRequested::new(user.clone(), "new@koel.test".into()).await?)
        .await?;
    send()
        .send(EmailChanged::new(user.clone(), "old@koel.test".into(), "new@koel.test".into()).await?)
        .await?;
    send().send(PasswordChanged::new(user.clone()).await?).await?;
    send().send(TwoFactorEnabled::new(user.clone()).await?).await?;
    send().send(TwoFactorDisabled::new(user.clone()).await?).await?;
    send().send(ResetPassword::new(user, "reset-token").await?).await?;

    let found: Value = client::get(format!("{MAILPIT}/search"))
        .query([("query", format!("to:\"{to}\""))])
        .await?
        .json()?;
    let messages = found["messages"].as_array().unwrap();
    assert_eq!(messages.len(), expected.len(), "{found}");

    for (subject, links) in expected {
        let message = messages
            .iter()
            .find(|message| message["Subject"] == subject)
            .unwrap_or_else(|| panic!("no email with the subject {subject:?}: {found}"));
        let id = message["ID"].as_str().unwrap();
        let email: Value = client::get(format!("{MAILPIT}/message/{id}")).await?.json()?;
        let html = email["HTML"].as_str().unwrap();
        let hrefs: Vec<&str> = html
            .split("href=\"")
            .skip(1)
            .map(|rest| rest.split('"').next().unwrap())
            .collect();

        assert_eq!(hrefs, links, "{subject}");
        for link in links.iter().skip(1) {
            assert!(
                email["Text"].as_str().unwrap().contains(link),
                "{subject}: {}",
                email["Text"]
            );
        }
    }
    Ok(())
}
