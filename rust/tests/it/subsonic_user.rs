//! Subsonic getUser and getAvatar: ports of tests/Feature/Subsonic/GetUserTest,
//! tests/Feature/KoelPlus/Subsonic/GetUserTest and tests/Feature/Subsonic/GetAvatarTest.

use std::sync::Arc;

use app::enums::Edition;
use app::models::{Organization, Role, User};
use app::services::license::LicenseStatus;
use laravel::model::create;
use laravel::storage;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;

const USER_KEYS: [&str; 14] = [
    "username",
    "email",
    "scrobblingEnabled",
    "adminRole",
    "settingsRole",
    "downloadRole",
    "uploadRole",
    "playlistRole",
    "coverArtRole",
    "commentRole",
    "podcastRole",
    "streamRole",
    "jukeboxRole",
    "shareRole",
];

fn api_key(user: &User) -> &str {
    user.subsonic_api_key.as_deref().expect("new users get a key")
}

fn encode(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

async fn user_with_role(role: Role) -> laravel::Result<User> {
    let user = User::factory().create().await?;
    user.sync_role(role).await?;

    Ok(user)
}

async fn outsider(avatar: Option<&str>) -> laravel::Result<User> {
    let organization = Organization::factory().create().await?;

    create!(User::factory() {
        organization_id: organization.id,
        avatar: avatar.map(str::to_owned),
    })
    .await
}

async fn get_user(app: &Application, as_user: &User, username: &str) -> TestResponse {
    app.get(format!(
        "/rest/getUser.view?apiKey={}&f=json&username={}",
        api_key(as_user),
        encode(username)
    ))
    .await
}

async fn get_avatar(app: &Application, as_user: &User, username: &str) -> TestResponse {
    app.get(format!(
        "/rest/getAvatar.view?apiKey={}&f=json&username={}",
        api_key(as_user),
        encode(username)
    ))
    .await
}

fn assert_user_structure(response: &TestResponse) {
    let json = response.json();
    let user = json["subsonic-response"]["user"]
        .as_object()
        .expect("the response has a user");
    let mut keys: Vec<&str> = user.keys().map(String::as_str).collect();
    let mut expected = USER_KEYS.to_vec();
    keys.sort_unstable();
    expected.sort_unstable();
    assert_eq!(keys, expected);
}

#[laravel::test]
async fn get_user_returns_self(app: Application) -> laravel::Result<()> {
    let user = user_with_role(Role::User).await?;

    let response = get_user(&app, &user, &user.email).await;

    response
        .assert_ok()
        .assert_json_path("subsonic-response.user.username", user.email.as_str())
        .assert_json_path("subsonic-response.user.adminRole", false)
        .assert_json_path("subsonic-response.user.uploadRole", false);
    assert_user_structure(&response);
    Ok(())
}

#[laravel::test]
async fn admin_can_query_other_users(app: Application) -> laravel::Result<()> {
    let admin = user_with_role(Role::Admin).await?;
    let other = user_with_role(Role::User).await?;

    let response = get_user(&app, &admin, &other.email).await;

    response
        .assert_ok()
        .assert_json_path("subsonic-response.user.username", other.email.as_str());
    assert_user_structure(&response);

    // The roles are the target's, not the caller's...
    get_user(&app, &admin, &admin.email)
        .await
        .assert_json_path("subsonic-response.user.adminRole", true)
        .assert_json_path("subsonic-response.user.coverArtRole", true);
    Ok(())
}

#[laravel::test]
async fn admin_querying_user_of_another_organization_returns_code_70(app: Application) -> laravel::Result<()> {
    let admin = user_with_role(Role::Admin).await?;
    let outsider = outsider(None).await?;

    get_user(&app, &admin, &outsider.email)
        .await
        .assert_ok()
        .assert_json_path("subsonic-response.error.code", 70)
        .assert_json_missing_path("subsonic-response.user");
    Ok(())
}

#[laravel::test]
async fn non_admin_querying_another_user_returns_code_50(app: Application) -> laravel::Result<()> {
    let alice = user_with_role(Role::User).await?;
    let bob = user_with_role(Role::User).await?;

    get_user(&app, &alice, &bob.email)
        .await
        .assert_ok()
        .assert_json_path("subsonic-response.error.code", 50);
    Ok(())
}

#[laravel::test]
async fn get_user_missing_username_returns_code_10(app: Application) -> laravel::Result<()> {
    let user = user_with_role(Role::User).await?;

    app.get(format!("/rest/getUser.view?apiKey={}&f=json", api_key(&user)))
        .await
        .assert_ok()
        .assert_json_path("subsonic-response.error.code", 10);
    Ok(())
}

#[laravel::test]
async fn plus_lets_a_manager_query_other_users(app: Application) -> laravel::Result<()> {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
    let manager = user_with_role(Role::Manager).await?;
    let other = user_with_role(Role::User).await?;

    get_user(&app, &manager, &other.email)
        .await
        .assert_json_path("subsonic-response.user.username", other.email.as_str());
    get_user(&app, &manager, &manager.email)
        .await
        .assert_json_path("subsonic-response.user.adminRole", false)
        .assert_json_path("subsonic-response.user.uploadRole", true);
    Ok(())
}

#[laravel::test]
async fn serves_avatar_bytes_when_custom_avatar_set(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("images")?;
    let png = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/fixtures/cover.png"))?;
    disk.put("sub_avatar_test.png", png.clone()).await?;
    let user = create!(User::factory() { avatar: Some("sub_avatar_test.png".to_owned()) }).await?;

    let response = app
        .get(format!(
            "/rest/getAvatar.view?apiKey={}&username={}",
            api_key(&user),
            encode(&user.email)
        ))
        .await;

    response
        .assert_ok()
        .assert_header("content-type", "image/png")
        .assert_header("content-length", png.len().to_string().as_str())
        .assert_header("content-disposition", "inline; filename=sub_avatar_test.png");
    assert_eq!(response.text(), String::from_utf8_lossy(&png));
    Ok(())
}

#[laravel::test]
async fn get_avatar_returns_code_70_when_no_custom_avatar(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    get_avatar(&app, &user, &user.email)
        .await
        .assert_ok()
        .assert_json_path("subsonic-response.error.code", 70)
        .assert_json_path("subsonic-response.error.message", "Avatar not set.");
    Ok(())
}

#[laravel::test]
async fn get_avatar_returns_code_70_when_the_file_is_missing(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("images")?;
    let user = create!(User::factory() { avatar: Some("gone.png".to_owned()) }).await?;

    get_avatar(&app, &user, &user.email)
        .await
        .assert_ok()
        .assert_json_path("subsonic-response.error.code", 70)
        .assert_json_path("subsonic-response.error.message", "Avatar file not found.");
    Ok(())
}

#[laravel::test]
async fn get_avatar_of_an_unknown_user_returns_code_70(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    get_avatar(&app, &user, "ghost")
        .await
        .assert_ok()
        .assert_json_path("subsonic-response.error.code", 70);
    Ok(())
}

#[laravel::test]
async fn get_avatar_of_a_user_of_another_organization_returns_code_70(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("images")?;
    disk.put("sub_avatar_outsider_test.png", "png").await?;
    let user = User::factory().create().await?;
    let outsider = outsider(Some("sub_avatar_outsider_test.png")).await?;

    get_avatar(&app, &user, &outsider.email)
        .await
        .assert_ok()
        .assert_json_path("subsonic-response.error.code", 70)
        .assert_json_path("subsonic-response.error.message", "The requested data was not found.");
    Ok(())
}
