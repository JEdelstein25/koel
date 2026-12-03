//! Port of tests/Feature/RadioStationTest.php, tests/Integration/Services/RadioServiceTest.php and
//! the radio half of tests/Feature/DisableablePodcastsAndRadioTest.php, plus the logo files a
//! write stores and deletes. RadioStationPolicyTest is in `policies`.

use std::net::IpAddr;

use app::models::{Organization, RadioStation, User};
use app::services::network::{Lookup, Network, Resolver};
use app::services::radio_service::{self as service, RadioStationCreateData, RadioStationUpdateData};
use app::services::token_manager;
use laravel::http::client;
use laravel::model::create;
use laravel::storage;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

/// tests/Helpers.php's `minimal_base64_encoded_image()`: an 8×8 PNG.
const MINIMAL_IMAGE: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAgAAAAIAQMAAAD+wSzIAAAABlBMVEX///+/v7+jQ3Y5AAAADklEQVQI12P4AIX8EAgALgAD/aNpbtEAAAAASUVORK5CYII";

/// Answers every host with a public address, like the PHP tests' `FakeNetwork`.
struct PublicNetwork;

impl Resolver for PublicNetwork {
    fn lookup<'a>(&'a self, _host: &'a str) -> Lookup<'a> {
        Box::pin(async { Ok(vec!["93.184.215.14".parse::<IpAddr>().unwrap()]) })
    }
}

/// `Http::fake(['*' => Http::response('', 200, ['Content-Type' => 'audio/mpeg'])])`.
fn audio_everywhere(app: &Application) -> client::HttpFake {
    app.swap(Network::with_resolver(PublicNetwork));
    client::fake().with("*", client::response().header("Content-Type", "audio/mpeg"))
}

fn radio_disabled() -> Application {
    app::testing::configure().with_env("RADIO_ENABLED", "false").create()
}

fn demo() -> Application {
    app::testing::configure().with_env("KOEL_DEMO", "true").create()
}

async fn send(app: &Application, method: &str, path: &str, body: Value, user: &User) -> laravel::Result<TestResponse> {
    let token = token_manager::create_token(user, &["*"]).await?.plain_text_token;
    let request = match method {
        "GET" => app.get(path),
        "POST" => app.post(path),
        "PUT" => app.put(path),
        "DELETE" => app.delete(path),
        _ => unreachable!(),
    };
    Ok(request.token(token).json(body).await)
}

/// `RadioStationResource::JSON_STRUCTURE`.
fn structure() -> Value {
    json!([
        "type",
        "name",
        "id",
        "url",
        "homepage_url",
        "logo",
        "description",
        "is_public",
        "created_at",
        { "permissions": ["edit", "delete"] },
    ])
}

async fn admin() -> laravel::Result<User> {
    User::factory().admin().create().await
}

async fn foreign_admin() -> laravel::Result<User> {
    let organization = Organization::factory().create().await?;
    User::factory()
        .admin()
        .for_(User::organization, &organization)
        .create()
        .await
}

async fn station(logo: Option<&str>) -> laravel::Result<RadioStation> {
    match logo {
        Some(logo) => create!(RadioStation::factory() { logo: logo }).await,
        None => RadioStation::factory().create().await,
    }
}

async fn owner(station: &RadioStation) -> laravel::Result<User> {
    station.user().first_or_fail().await
}

fn update_data() -> Value {
    json!({
        "url": "https://example.com/updated-stream",
        "name": "Updated Radio Station",
        "logo": null,
        "description": "An updated test radio station",
        "is_public": false,
    })
}

#[laravel::test]
async fn create_with_private_url_does_not_probe_it(app: Application) -> laravel::Result<()> {
    let http = audio_everywhere(&app);
    let user = User::factory().create().await?;

    send(
        &app,
        "POST",
        "/api/radio/stations",
        json!({ "url": "http://127.0.0.1/stream", "name": "Internal" }),
        &user,
    )
    .await?
    .assert_status(422)
    .assert_invalid_messages(&[("url", "The url must point to a public URL.")]);

    http.assert_not_sent(|request| request.url().contains("127.0.0.1"));

    Ok(())
}

#[laravel::test]
async fn create(app: Application) -> laravel::Result<()> {
    let _http = audio_everywhere(&app);
    let disk = storage::fake("images")?;
    let user = User::factory().create().await?;

    let response = send(
        &app,
        "POST",
        "/api/radio/stations",
        json!({
            "url": "https://example.com/stream",
            "name": "Test Radio Station",
            "logo": MINIMAL_IMAGE,
            "description": "A test radio station",
            "is_public": true,
        }),
        &user,
    )
    .await?;
    response
        .assert_status(201)
        .assert_json_structure(structure())
        .assert_json_path("favorite", false)
        .assert_json_path("permissions.edit", true);

    let station = RadioStation::query()
        .filter(RadioStation::user_id.eq(user.id))
        .first_or_fail()
        .await?;
    assert_eq!(station.url, "https://example.com/stream");
    assert_eq!(station.name, "Test Radio Station");
    assert_eq!(station.description.as_deref(), Some("A test radio station"));
    assert!(station.is_public);
    assert_eq!(station.id.as_str().len(), 26);
    let logo = station.logo.clone().expect("a stored logo");
    assert!(disk.exists(&logo).await?);
    assert!(response.json()["logo"].as_str().unwrap().ends_with(&logo));

    Ok(())
}

#[laravel::test]
async fn create_without_is_public_is_a_server_error_as_in_php(app: Application) -> laravel::Result<()> {
    let _http = audio_everywhere(&app);
    let user = User::factory().create().await?;

    send(
        &app,
        "POST",
        "/api/radio/stations",
        json!({ "url": "https://example.com/stream", "name": "Public?" }),
        &user,
    )
    .await?
    .assert_status(500);
    assert_eq!(RadioStation::query().count().await?, 0);

    Ok(())
}

#[laravel::test]
async fn update_keeping_logo_intact(app: Application) -> laravel::Result<()> {
    let _http = audio_everywhere(&app);
    let station = station(Some("neat-logo.webp")).await?;

    send(
        &app,
        "PUT",
        &format!("/api/radio/stations/{}", station.id),
        json!({
            "url": "https://example.com/updated-stream",
            "name": "Updated Radio Station",
            "description": "An updated test radio station",
            "is_public": false,
        }),
        &owner(&station).await?,
    )
    .await?
    .assert_ok()
    .assert_json_structure(structure());

    let station = RadioStation::find_or_fail(station.id.clone()).await?;
    assert_eq!(station.logo.as_deref(), Some("neat-logo.webp"));
    assert_eq!(station.url, "https://example.com/updated-stream");
    assert_eq!(station.name, "Updated Radio Station");
    assert_eq!(station.description.as_deref(), Some("An updated test radio station"));
    assert!(!station.is_public);

    Ok(())
}

#[laravel::test]
async fn update_with_new_logo_deletes_the_old_one(app: Application) -> laravel::Result<()> {
    let _http = audio_everywhere(&app);
    let disk = storage::fake("images")?;
    disk.put("old-logo.webp", "old").await?;
    let station = station(Some("old-logo.webp")).await?;

    send(
        &app,
        "PUT",
        &format!("/api/radio/stations/{}", station.id),
        json!({
            "url": "https://example.com/updated-stream",
            "name": "Updated Radio Station",
            "logo": MINIMAL_IMAGE,
            "is_public": true,
        }),
        &owner(&station).await?,
    )
    .await?
    .assert_ok()
    .assert_json_structure(structure());

    let logo = RadioStation::find_or_fail(station.id.clone()).await?.logo.expect("a new logo");
    assert_ne!(logo, "old-logo.webp");
    assert!(disk.exists(&logo).await?);
    assert!(!disk.exists("old-logo.webp").await?);

    Ok(())
}

#[laravel::test]
async fn update_removing_logo(app: Application) -> laravel::Result<()> {
    let _http = audio_everywhere(&app);
    let station = station(None).await?;

    send(
        &app,
        "PUT",
        &format!("/api/radio/stations/{}", station.id),
        json!({
            "url": "https://example.com/updated-stream",
            "name": "Updated Radio Station",
            "logo": "",
            "is_public": true,
        }),
        &owner(&station).await?,
    )
    .await?
    .assert_ok()
    .assert_json_path("logo", Value::Null);

    let logo = RadioStation::find_or_fail(station.id.clone()).await?.logo;
    assert!(logo.is_none_or(|logo| logo.is_empty()));

    Ok(())
}

#[laravel::test]
async fn who_may_update(app: Application) -> laravel::Result<()> {
    let _http = audio_everywhere(&app);
    let station = station(None).await?;
    let path = format!("/api/radio/stations/{}", station.id);

    // normalNonAdminCannotUpdate, adminFromOtherOrgCannotUpdate, adminFromSameOrgCanUpdate.
    send(&app, "PUT", &path, update_data(), &User::factory().create().await?)
        .await?
        .assert_status(403);
    send(&app, "PUT", &path, update_data(), &foreign_admin().await?)
        .await?
        .assert_status(403);
    send(&app, "PUT", &path, update_data(), &admin().await?)
        .await?
        .assert_ok();

    Ok(())
}

#[laravel::test]
async fn list_all(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let own = create!(RadioStation::factory() { user: &user }).await?;
    let public = create!(RadioStation::factory() { is_public: true }).await?;
    // Not public, and public but in another organization.
    create!(RadioStation::factory() { is_public: false }).await?;
    create!(RadioStation::factory() { is_public: false }).await?;
    let organization = Organization::factory().create().await?;
    let outsider = User::factory().for_(User::organization, &organization).create().await?;
    create!(RadioStation::factory() { user: &outsider, is_public: true }).await?;

    send(&app, "GET", "/api/radio/stations", Value::Null, &user)
        .await?
        .assert_ok()
        .assert_json_structure(json!({ "*": structure() }))
        .assert_json_count(2)
        .assert_json_fragment(json!({ "id": own.id.as_str() }))
        .assert_json_fragment(json!({ "id": public.id.as_str() }));

    Ok(())
}

#[laravel::test]
async fn destroy_deletes_the_station_and_its_logo(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("images")?;
    disk.put("logo.webp", "logo").await?;
    let station = station(Some("logo.webp")).await?;

    send(
        &app,
        "DELETE",
        &format!("/api/radio/stations/{}", station.id),
        Value::Null,
        &owner(&station).await?,
    )
    .await?
    .assert_no_content();

    assert!(RadioStation::find(station.id.clone()).await?.is_none());
    assert!(!disk.exists("logo.webp").await?);

    Ok(())
}

#[laravel::test]
async fn who_may_delete(app: Application) -> laravel::Result<()> {
    let station = station(None).await?;
    let path = format!("/api/radio/stations/{}", station.id);

    // nonAdminCannotDelete, adminFromOtherOrgCannotDelete, adminFromSameOrgCanDelete.
    send(&app, "DELETE", &path, Value::Null, &User::factory().create().await?)
        .await?
        .assert_status(403);
    send(&app, "DELETE", &path, Value::Null, &foreign_admin().await?)
        .await?
        .assert_status(403);
    send(&app, "DELETE", &path, Value::Null, &admin().await?)
        .await?
        .assert_no_content();
    assert!(RadioStation::find(station.id.clone()).await?.is_none());

    Ok(())
}

#[laravel::test]
async fn listing_permissions(app: Application) -> laravel::Result<()> {
    // listingIncludesEditAndDeletePermissionsForOwner
    let user = User::factory().create().await?;
    create!(RadioStation::factory() { user: &user }).await?;
    send(&app, "GET", "/api/radio/stations", Value::Null, &user)
        .await?
        .assert_json_count(1)
        .assert_json_path("0.permissions.edit", true)
        .assert_json_path("0.permissions.delete", true);

    // ...ForAdminInSameOrg and ...DeniesEditAndDeletePermissionsForRandomUser; an admin of another
    // organization doesn't see the station at all.
    let public = create!(RadioStation::factory() { is_public: true }).await?;
    let admin = admin().await?;
    let listed = send(&app, "GET", "/api/radio/stations", Value::Null, &admin).await?.json();
    let entry = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == public.id.as_str())
        .expect("the public station");
    assert_eq!(entry["permissions"], json!({ "edit": true, "delete": true }));

    send(&app, "GET", "/api/radio/stations", Value::Null, &User::factory().create().await?)
        .await?
        .assert_json_path("0.permissions.edit", false)
        .assert_json_path("0.permissions.delete", false);
    send(&app, "GET", "/api/radio/stations", Value::Null, &foreign_admin().await?)
        .await?
        .assert_json_count(0);

    Ok(())
}

#[laravel::test]
async fn create_rejects_a_url_the_user_already_has(app: Application) -> laravel::Result<()> {
    let _http = audio_everywhere(&app);
    let station = create!(RadioStation::factory() { url: "https://example.com/stream" }).await?;

    send(
        &app,
        "POST",
        "/api/radio/stations",
        json!({ "url": "https://example.com/stream", "name": "Copy" }),
        &owner(&station).await?,
    )
    .await?
    .assert_invalid_messages(&[("url", "The url has already been taken.")]);

    Ok(())
}

#[laravel::test]
async fn update_rejects_another_stations_url_but_keeps_its_own(app: Application) -> laravel::Result<()> {
    let _http = audio_everywhere(&app);
    let station = create!(RadioStation::factory() { url: "https://example.com/one" }).await?;
    let user = owner(&station).await?;
    create!(RadioStation::factory() { user: &user, url: "https://example.com/two" }).await?;
    let path = format!("/api/radio/stations/{}", station.id);

    send(&app, "PUT", &path, json!({ "url": "https://example.com/two", "name": "One" }), &user)
        .await?
        .assert_invalid(&["url"]);
    send(&app, "PUT", &path, json!({ "url": "https://example.com/one", "name": "Renamed" }), &user)
        .await?
        .assert_ok();

    Ok(())
}

#[laravel::test]
async fn validation_follows_the_form_request(app: Application) -> laravel::Result<()> {
    let _http = audio_everywhere(&app);
    let user = User::factory().create().await?;

    // `url` accepts any protocol Laravel knows, so SafeUrl gives the FTP URL's error; the homepage
    // only needs to be a URL.
    send(
        &app,
        "POST",
        "/api/radio/stations",
        json!({
            "url": "ftp://example.com/stream",
            "name": 42,
            "logo": "data:nope",
            "description": ["x"],
            "is_public": "true",
            "homepage_url": "nope",
        }),
        &user,
    )
    .await?
    .assert_status(422)
    .assert_exact_json(json!({
        "message": "The url must use HTTP or HTTPS. (and 5 more errors)",
        "errors": {
            "url": ["The url must use HTTP or HTTPS."],
            "name": ["The name must be a string."],
            "logo": ["Invalid image for logo"],
            "description": ["The description must be a string."],
            "is_public": ["The is public field must be true or false."],
            "homepage_url": ["The homepage url format is invalid."],
        },
    }));

    // An update's `is_public` isn't nullable, and its `logo` must be text.
    let station = create!(RadioStation::factory() { user: &user }).await?;
    send(
        &app,
        "PUT",
        &format!("/api/radio/stations/{}", station.id),
        json!({ "url": station.url, "name": "x", "is_public": null, "logo": 12345678 }),
        &user,
    )
    .await?
    .assert_invalid_messages(&[
        ("logo", "The logo must be a string."),
        ("is_public", "The is public field must be true or false."),
    ]);

    Ok(())
}

#[laravel::test(app = demo)]
async fn demo_mode_refuses_writes_except_to_admins(app: Application) -> laravel::Result<()> {
    let _http = audio_everywhere(&app);
    let station = station(None).await?;
    let path = format!("/api/radio/stations/{}", station.id);
    let owner = owner(&station).await?;

    send(&app, "PUT", &path, update_data(), &owner)
        .await?
        .assert_status(403)
        .assert_json_path("message", "This action is disabled in demo mode.");
    send(&app, "DELETE", &path, Value::Null, &owner).await?.assert_status(403);
    // The binding answers first.
    send(&app, "DELETE", "/api/radio/stations/01ARZ3NDEKTSV4RRFFQ69G5FAV", Value::Null, &owner)
        .await?
        .assert_status(404);
    send(&app, "DELETE", &path, Value::Null, &admin().await?)
        .await?
        .assert_no_content();

    Ok(())
}

#[laravel::test]
async fn serve_radio_when_enabled(app: Application) -> laravel::Result<()> {
    send(&app, "GET", "/api/radio/stations", Value::Null, &admin().await?)
        .await?
        .assert_successful();

    Ok(())
}

#[laravel::test(app = radio_disabled)]
async fn refuse_radio_when_disabled(app: Application) -> laravel::Result<()> {
    let admin = admin().await?;
    let station = station(None).await?;
    let path = format!("/api/radio/stations/{}", station.id);

    send(&app, "GET", "/api/radio/stations", Value::Null, &admin)
        .await?
        .assert_status(404);
    send(&app, "POST", "/api/radio/stations", json!({}), &admin)
        .await?
        .assert_status(404);
    send(&app, "PUT", &path, update_data(), &admin).await?.assert_status(404);
    send(&app, "DELETE", &path, Value::Null, &admin).await?.assert_status(404);
    assert!(RadioStation::find(station.id.clone()).await?.is_some());

    Ok(())
}

#[laravel::test]
async fn service_creates_a_radio_station(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let station = service::create_radio_station(
        RadioStationCreateData {
            url: "https://example.com/stream".into(),
            name: "Test Radio".into(),
            description: "A test radio station".into(),
            is_public: true,
            ..Default::default()
        },
        &user,
    )
    .await?;

    assert_eq!(station.name, "Test Radio");
    assert_eq!(station.url, "https://example.com/stream");
    assert!(station.is_public);
    assert_eq!(station.description.as_deref(), Some("A test radio station"));
    assert_eq!(station.user_id, user.id);
    assert!(station.logo.is_none());

    Ok(())
}

#[laravel::test]
async fn service_updates_a_radio_station(_app: Application) -> laravel::Result<()> {
    let mut station = create!(RadioStation::factory() { is_public: true }).await?;

    let updated = service::update_radio_station(
        &mut station,
        RadioStationUpdateData {
            name: "Updated Radio".into(),
            url: "https://example.com/new-stream".into(),
            description: "An updated test radio station".into(),
            ..Default::default()
        },
    )
    .await?;

    assert_eq!(updated.name, "Updated Radio");
    assert_eq!(updated.url, "https://example.com/new-stream");
    assert!(!updated.is_public);
    assert_eq!(updated.description.as_deref(), Some("An updated test radio station"));

    Ok(())
}
