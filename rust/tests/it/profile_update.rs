//! `PUT api/me` and `PATCH api/me/preferences`: the update parts of tests/Feature/ProfileTest.php,
//! tests/Feature/KoelPlus/ProfileTest.php and tests/Feature/UpdateUserPreferenceTest.php.
//!
//! UpdateUserPreferenceTest's two tests of a preference an extension registers aren't ported:
//! koel's Rust preferences are a fixed set, and an unregistered key is refused as the second test
//! expects (see `refuse_to_save_an_unknown_preference`).

use app::models::{Organization, User};
use app::services::token_manager;
use laravel::model::create;
use laravel::storage;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

/// tests/Helpers.php's `minimal_base64_encoded_image()`: an 8×8 PNG.
const MINIMAL_IMAGE: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAgAAAAIAQMAAAD+wSzIAAAABlBMVEX///+/v7+jQ3Y5AAAADklEQVQI12P4AIX8EAgALgAD/aNpbtEAAAAASUVORK5CYII";

/// phpunit.xml's log mailer, so an email change applies right away.
fn without_mailer() -> Application {
    app::testing::configure().with_env("MAIL_MAILER", "log").create()
}

fn in_demo() -> Application {
    app::testing::configure()
        .with_envs([("MAIL_MAILER", "log"), ("KOEL_DEMO", "true")])
        .create()
}

async fn create_user(email: &str, avatar: Option<&str>) -> laravel::Result<User> {
    create!(User {
        organization_id: Organization::default_organization().await?.id,
        name: "Original",
        email,
        password: "secret-password",
        avatar: avatar.map(str::to_owned),
    })
    .await
}

async fn token(user: &User) -> laravel::Result<String> {
    Ok(token_manager::create_token(user, &["*"]).await?.plain_text_token)
}

async fn put_me(app: &Application, user: &User, body: Value) -> laravel::Result<TestResponse> {
    Ok(app.put("/api/me").token(token(user).await?).json(body).await)
}

async fn patch_preference(app: &Application, user: &User, body: Value) -> laravel::Result<TestResponse> {
    Ok(app.patch("/api/me/preferences").token(token(user).await?).json(body).await)
}

async fn reload(user: &User) -> laravel::Result<User> {
    User::find_or_fail(user.id).await
}

#[laravel::test(app = without_mailer)]
async fn update_profile(app: Application) -> laravel::Result<()> {
    let user = create_user("original@koel.test", None).await?;

    let response = put_me(&app, &user, json!({ "name": "Foo", "email": "bar@baz.com" })).await?;

    response.assert_ok();
    // It answers with the updated user as `UserResource`.
    assert_eq!(response.json()["name"], "Foo");
    assert_eq!(response.json()["email"], "bar@baz.com");
    let user = reload(&user).await?;
    assert_eq!(user.name, "Foo");
    assert_eq!(user.email, "bar@baz.com");
    Ok(())
}

#[laravel::test(app = without_mailer)]
async fn update_profile_with_avatar(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("images")?;
    let user = create_user("original@koel.test", None).await?;

    put_me(
        &app,
        &user,
        json!({ "name": "Foo", "email": "bar@baz.com", "avatar": MINIMAL_IMAGE }),
    )
    .await?
    .assert_ok();

    let avatar = reload(&user).await?.avatar.expect("an avatar");
    assert!(avatar.ends_with(".avif"), "{avatar}");
    assert!(disk.exists(&avatar).await?);
    Ok(())
}

#[laravel::test(app = without_mailer)]
async fn update_profile_keeping_avatar(app: Application) -> laravel::Result<()> {
    let user = create_user("original@koel.test", Some("foo.jpg")).await?;

    put_me(&app, &user, json!({ "name": "Foo", "email": "bar@baz.com" }))
        .await?
        .assert_ok();

    assert_eq!(reload(&user).await?.avatar.as_deref(), Some("foo.jpg"));
    Ok(())
}

#[laravel::test(app = without_mailer)]
async fn update_profile_removing_avatar(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("images")?;
    disk.put("foo.jpg", "old avatar").await?;
    let user = create_user("original@koel.test", Some("foo.jpg")).await?;

    put_me(
        &app,
        &user,
        json!({ "name": "Foo", "email": "original@koel.test", "avatar": null }),
    )
    .await?
    .assert_ok();

    assert_eq!(reload(&user).await?.avatar, None);
    // UserObserver's ModelImageObserver deletes the file the avatar no longer uses.
    assert!(!disk.exists("foo.jpg").await?);
    Ok(())
}

#[laravel::test(app = without_mailer)]
async fn update_profile_rejects_avatar_that_is_not_image_data(app: Application) -> laravel::Result<()> {
    let user = create_user("original@koel.test", Some("foo.jpg")).await?;

    for avatar in [
        "https://example.com/avatar.jpg",
        "data:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==",
    ] {
        put_me(
            &app,
            &user,
            json!({ "name": "Foo", "email": "original@koel.test", "avatar": avatar }),
        )
        .await?
        .assert_unprocessable();

        assert_eq!(reload(&user).await?.avatar.as_deref(), Some("foo.jpg"), "{avatar}");
    }
    Ok(())
}

#[laravel::test(app = without_mailer)]
async fn update_profile_refuses_another_users_email(app: Application) -> laravel::Result<()> {
    create_user("taken@koel.test", None).await?;
    let user = create_user("original@koel.test", None).await?;

    let response = put_me(&app, &user, json!({ "name": "Foo", "email": "taken@koel.test" })).await?;

    response.assert_unprocessable();
    assert_eq!(
        response.json()["errors"]["email"],
        json!(["The email has already been taken."])
    );
    // The user's own address is no clash.
    put_me(&app, &user, json!({ "name": "Foo", "email": "original@koel.test" }))
        .await?
        .assert_ok();
    Ok(())
}

#[laravel::test(app = in_demo)]
async fn disabled_in_demo(app: Application) -> laravel::Result<()> {
    let user = create_user("original@example.com", None).await?;

    let response = put_me(&app, &user, json!({ "name": "Foo", "email": "bar@baz.com" })).await?;

    response.assert_no_content();
    assert_eq!(response.text(), "");
    let user = reload(&user).await?;
    assert_eq!(user.name, "Original");
    assert_eq!(user.email, "original@example.com");
    Ok(())
}

#[laravel::test(app = without_mailer)]
async fn update_sso_profile(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("images")?;
    let user = create!(User {
        organization_id: Organization::default_organization().await?.id,
        name: "SSO User",
        email: "user@koel.dev",
        sso_provider: "Google",
        sso_id: "123",
    })
    .await?;
    assert!(!user.has_custom_avatar());

    put_me(
        &app,
        &user,
        json!({ "name": "Bruce Dickinson", "email": "bruce@iron.com", "avatar": MINIMAL_IMAGE }),
    )
    .await?
    .assert_ok();

    let user = reload(&user).await?;
    assert_eq!(user.name, "Bruce Dickinson");
    // An SSO user keeps the email their provider gave.
    assert_eq!(user.email, "user@koel.dev");
    assert!(user.has_custom_avatar());
    Ok(())
}

#[laravel::test]
async fn refuse_to_save_an_unknown_preference(app: Application) -> laravel::Result<()> {
    let user = create_user("original@koel.test", None).await?;

    let response = patch_preference(&app, &user, json!({ "key": "fake_extension", "value": false })).await?;

    response.assert_unprocessable();
    assert_eq!(
        response.json()["errors"]["key"],
        json!(["Invalid or uncustomizable user preference key."])
    );
    Ok(())
}

#[laravel::test]
async fn save_a_customizable_preference(app: Application) -> laravel::Result<()> {
    let user = create_user("original@koel.test", None).await?;

    patch_preference(&app, &user, json!({ "key": "volume", "value": 3 }))
        .await?
        .assert_no_content();

    assert_eq!(reload(&user).await?.decoded_preferences()?.volume, 3.0);
    Ok(())
}

#[laravel::test]
async fn refuse_to_save_equalizer_presets_outside_their_own_endpoints(app: Application) -> laravel::Result<()> {
    let user = create_user("original@koel.test", None).await?;

    patch_preference(
        &app,
        &user,
        json!({
            "key": "equalizer_presets",
            "value": [{ "name": "Bass", "preamp": 0, "gains": vec![0; 10] }],
        }),
    )
    .await?
    .assert_unprocessable();

    assert!(reload(&user).await?.decoded_preferences()?.equalizer_presets.is_empty());
    Ok(())
}

#[laravel::test]
async fn saving_a_preference_keeps_the_others(app: Application) -> laravel::Result<()> {
    let user = create_user("original@koel.test", None).await?;
    patch_preference(&app, &user, json!({ "key": "theme", "value": "pines" }))
        .await?
        .assert_no_content();

    // A missing value sets the preference back to its default; values are cast as PHP casts them.
    patch_preference(&app, &user, json!({ "key": "lyrics_zoom_level", "value": "3" }))
        .await?
        .assert_no_content();
    patch_preference(&app, &user, json!({ "key": "volume" }))
        .await?
        .assert_no_content();

    let preferences = reload(&user).await?.decoded_preferences()?;
    assert_eq!(preferences.theme, "pines");
    assert_eq!(preferences.lyrics_zoom_level, 3);
    assert_eq!(preferences.volume, 7.0);
    Ok(())
}
