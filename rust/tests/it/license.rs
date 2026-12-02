//! Port of the status paths of tests/Integration/Services/License/LicenseServiceTest.php, plus the
//! Plus and demo gates (RestrictPlusFeatures, HandleDemoMode) and licenses that PHP and Rust
//! write for each other. Activation and deactivation belong to the license commands and routes.

use std::path::Path;
use std::sync::Arc;

use app::enums::Edition;
use app::http::middleware::{disabled_in_demo, requires_demo, requires_plus};
use app::models::{License, User};
use app::services::license::{self, CACHE_KEY, LicenseService, LicenseStatus, ResolvedStatus, Status};
use app::services::token_manager;
use app::testing::{SharedDatabase, http_fixture, sent_path};
use laravel::auth::Authenticate;
use laravel::cache;
use laravel::db::{self, col};
use laravel::http::Method;
use laravel::http::client;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const VALIDATE: &str = "127.0.0.1:9/v1/licenses/validate";

fn validated() -> client::FakeResponse {
    http_fixture("lemonsqueezy/license-validated-successful.json")
}

async fn cached() -> laravel::Result<Option<ResolvedStatus>> {
    cache::get::<ResolvedStatus>(CACHE_KEY).await
}

#[laravel::test]
async fn get_license_status_from_cache(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    let license = License::factory().create().await?;
    cache::put(CACHE_KEY, ResolvedStatus { status: Status::Valid, license_id: Some(license.id) }, 1.week()).await?;

    let status = LicenseService::status(true).await?;

    assert!(status.is_valid());
    assert_eq!(status.license().await?.map(|found| found.id), Some(license.id));
    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn get_license_status_with_no_licenses(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();

    assert!(LicenseService::status(true).await?.has_no_license());
    assert_eq!(license::edition().await?, Edition::Community);
    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn get_license_status_validates_with_api(_app: Application) -> laravel::Result<()> {
    let http = client::fake().with(VALIDATE, validated()).prevent_stray_requests();
    let license = License::factory().create().await?;
    let instance_id = license.decoded_instance().unwrap().id;
    assert_eq!(cached().await?, None);

    let status = LicenseService::status(true).await?;

    assert!(status.is_valid());
    assert_eq!(cached().await?, Some(status));
    http.assert_sent_count(1);
    http.assert_sent(|request| {
        *request.method() == Method::POST
            && sent_path(request) == "http://127.0.0.1:9/v1/licenses/validate"
            && request.has_header("accept", "application/json")
            && request.data() == json!({ "license_key": license.key.0.clone(), "instance_id": instance_id })
    });

    // updateOrCreate keyed by sha1(key . APP_KEY), with the API's key, instance, customer and dates.
    let saved = status.license().await?.unwrap();
    let app_key = laravel::config().app.key.clone().unwrap();
    assert_eq!(saved.key.0, "38b1460a-5104-4067-a91d-77b872934d51");
    assert_eq!(saved.hash.as_deref(), Some(sha1(&format!("{}{app_key}", saved.key.0)).as_str()));
    let instance = saved.decoded_instance().unwrap();
    assert_eq!(instance.id, "47596ad9-a811-4ebf-ac8a-03fc7b6d2a17");
    assert_eq!(instance.created_at.to_string(), "2021-04-06T14:08:46");
    let meta = saved.decoded_meta().unwrap();
    assert_eq!(
        (meta.customer_id.as_str(), meta.customer_name.as_str()),
        ("6", "Luke Skywalker")
    );
    assert_eq!(saved.created.unwrap().to_string(), "2021-03-25T11:10:18");
    assert_eq!(saved.expires_at.unwrap().to_string(), "2022-03-25T11:10:18");
    Ok(())
}

/// The license the API validates is the one already stored: it is updated, not duplicated.
#[laravel::test]
async fn validating_updates_the_stored_license(_app: Application) -> laravel::Result<()> {
    let _http = client::fake().with(VALIDATE, validated()).prevent_stray_requests();
    let key = "38b1460a-5104-4067-a91d-77b872934d51";
    let app_key = laravel::config().app.key.clone().unwrap();
    let mut license = License::factory().create().await?;
    laravel::model::update!(license {
        key: app::crypt::SerializedString(key.to_owned()),
        hash: Some(sha1(&format!("{key}{app_key}"))),
    })
    .await?;

    let status = LicenseService::status(true).await?;

    assert_eq!(status.license_id, Some(license.id));
    assert_eq!(License::query().count().await?, 1);
    Ok(())
}

#[laravel::test]
async fn get_license_status_validates_with_api_with_invalid_license(_app: Application) -> laravel::Result<()> {
    let license = License::factory().create().await?;

    for code in [400, 404] {
        cache::forget(CACHE_KEY).await?;
        let _http = client::fake()
            .with(VALIDATE, http_fixture("lemonsqueezy/license-invalid.json").status(code))
            .prevent_stray_requests();

        let status = LicenseService::status(false).await?;

        assert_eq!(status, ResolvedStatus { status: Status::Invalid, license_id: Some(license.id) }, "HTTP {code}");
        assert_eq!(cached().await?, Some(status));
    }
    Ok(())
}

#[laravel::test]
async fn get_license_status_is_unknown_when_validation_cannot_conclude(_app: Application) -> laravel::Result<()> {
    let license = License::factory().create().await?;

    for code in [429, 500, 502, 503, 504] {
        let _http = client::fake()
            .with(VALIDATE, client::response().status(code))
            .prevent_stray_requests();

        let status = LicenseService::status(false).await?;

        assert_eq!(status, ResolvedStatus { status: Status::Unknown, license_id: Some(license.id) }, "HTTP {code}");
    }

    // PHP's FatalRequestException: no answer at all.
    let _http = client::fake().with(VALIDATE, client::failed_connection()).prevent_stray_requests();
    assert_eq!(LicenseService::status(false).await?.status, Status::Unknown);
    Ok(())
}

#[laravel::test]
async fn get_license_status_caches_an_unknown_status_only_briefly(app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with(VALIDATE, client::response().status(503))
        .prevent_stray_requests();
    License::factory().create().await?;

    // Each scope is a request of its own, with its own resolved status.
    app.scope(async || LicenseService::status(true).await).await?;
    app.scope(async || LicenseService::status(true).await).await?;
    http.assert_sent_count(1);

    app.travel(14.minutes());
    app.scope(async || LicenseService::status(true).await).await?;
    http.assert_sent_count(1);

    app.travel(2.minutes());
    app.scope(async || LicenseService::status(true).await).await?;
    http.assert_sent_count(2);
    Ok(())
}

#[laravel::test]
async fn a_conclusive_status_is_cached_for_a_week(app: Application) -> laravel::Result<()> {
    let http = client::fake().with(VALIDATE, validated()).prevent_stray_requests();
    License::factory().create().await?;

    app.scope(async || LicenseService::status(true).await).await?;
    app.travel(6.days());
    app.scope(async || LicenseService::status(true).await).await?;
    http.assert_sent_count(1);

    app.travel(2.days());
    app.scope(async || LicenseService::status(true).await).await?;
    http.assert_sent_count(2);
    Ok(())
}

#[laravel::test]
async fn get_license_status_resolves_only_once(_app: Application) -> laravel::Result<()> {
    let http = client::fake().with(VALIDATE, validated()).prevent_stray_requests();
    License::factory().create().await?;

    let first = LicenseService::status(true).await?;
    // Neither the database nor the cache is read again within the request.
    db::table("licenses").delete().await?;
    cache::forget(CACHE_KEY).await?;

    assert_eq!(LicenseService::status(true).await?, first);
    assert!(license::is_plus().await?);
    http.assert_sent_count(1);
    Ok(())
}

#[laravel::test]
async fn a_tampered_key_is_invalid(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    let license = License::factory().create().await?;
    db::table("licenses")
        .filter(col("id").eq(license.id))
        .update(db::values! { key: "not-an-encrypted-payload" })
        .await?;

    let status = LicenseService::status(true).await?;

    assert_eq!(status, ResolvedStatus { status: Status::Invalid, license_id: Some(license.id) });
    assert_eq!(cached().await?, Some(status));
    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn get_license_status_does_not_cache_a_failure_that_is_not_the_validation_service(
    _app: Application,
) -> laravel::Result<()> {
    let _http = client::fake()
        .with(VALIDATE, client::response().json(json!({ "not": "a license" })))
        .prevent_stray_requests();
    License::factory().create().await?;

    assert_eq!(LicenseService::status(true).await?.status, Status::Unknown);
    assert_eq!(cached().await?, None);
    Ok(())
}

/// The registered service, not a swapped-in edition, makes koel Plus once the license validates:
/// edition(), the roles and the policies all follow it.
#[laravel::test]
async fn the_registered_service_makes_koel_plus(_app: Application) -> laravel::Result<()> {
    let _http = client::fake().with(VALIDATE, validated()).prevent_stray_requests();
    assert_eq!(license::edition().await?, Edition::Community);
    License::factory().create().await?;

    assert_eq!(LicenseService::status(false).await?.status, Status::Valid);
    assert_eq!(license::edition().await?, Edition::Plus);
    assert!(license::require_plus().await.is_ok());
    assert!(app::models::Role::Manager.available(license::edition().await?));
    Ok(())
}

#[laravel::test]
async fn require_plus_fails_on_community(_app: Application) -> laravel::Result<()> {
    let error = license::require_plus().await.unwrap_err();

    assert_eq!(error.to_string(), "This feature is only available in Koel Plus.");
    Ok(())
}

fn test_routes(route: &mut Router) {
    route.middleware(Authenticate::via::<app::http::auth::ApiToken>()).group(|route| {
        route.get("/test/plus", async || "plus").middleware(requires_plus(404));
        route.get("/test/plus-402", async || "plus").middleware(requires_plus(402));
        route.get("/test/demo", async || "demo").middleware(disabled_in_demo(403, true));
        route.get("/test/demo-strict", async || "demo").middleware(disabled_in_demo(403, false));
        route.get("/test/demo-only", async || "demo").middleware(requires_demo(403, true));
    });
}

fn gated() -> Application {
    app::testing::configure().with_routing(|routing, _| { routing.api(test_routes); }).create()
}

fn gated_demo() -> Application {
    app::testing::configure()
        .with_env("KOEL_DEMO", "true")
        .with_routing(|routing, _| { routing.api(test_routes); })
        .create()
}

async fn token(user: &User) -> laravel::Result<String> {
    Ok(token_manager::create_token(user, &["*"]).await?.plain_text_token)
}

async fn get(app: &Application, path: &str, user: &User) -> laravel::Result<TestResponse> {
    Ok(app.get(path).token(token(user).await?).header("accept", "application/json").await)
}

#[laravel::test(app = gated)]
async fn requires_plus_hides_the_route_on_community(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let response = get(&app, "/api/test/plus", &user).await?;
    response.assert_status(404);
    assert_eq!(response.json(), json!({ "message": "" }));
    get(&app, "/api/test/plus-402", &user).await?.assert_status(402);
    // The guest's 401 comes first, as PHP's middleware priority orders it.
    app.get("/api/test/plus").header("accept", "application/json").await.assert_status(401);

    // A browser gets koel's 404 page.
    let page = app.get("/api/test/plus").token(token(&user).await?).header("accept", "text/html").await;
    page.assert_status(404);
    assert!(page.text().contains("Not Found"));
    Ok(())
}

#[laravel::test(app = gated)]
async fn requires_plus_lets_plus_through(app: Application) -> laravel::Result<()> {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
    let user = User::factory().create().await?;

    let response = get(&app, "/api/test/plus", &user).await?;

    response.assert_ok();
    assert_eq!(response.text(), "plus");
    Ok(())
}

/// A request on an install whose license validates, with nothing swapped in.
#[laravel::test(app = gated)]
async fn requires_plus_follows_the_real_license(app: Application) -> laravel::Result<()> {
    let _http = client::fake().with(VALIDATE, validated()).prevent_stray_requests();
    License::factory().create().await?;
    let user = User::factory().create().await?;

    get(&app, "/api/test/plus", &user).await?.assert_ok();
    Ok(())
}

#[laravel::test(app = gated_demo)]
async fn disabled_in_demo_refuses_users_but_not_admins(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let admin = User::factory().admin().create().await?;

    let refused = get(&app, "/api/test/demo", &user).await?;
    refused.assert_status(403);
    assert_eq!(refused.json(), json!({ "message": "This action is disabled in demo mode." }));
    get(&app, "/api/test/demo", &admin).await?.assert_ok();
    get(&app, "/api/test/demo-strict", &admin).await?.assert_status(403);
    get(&app, "/api/test/demo-only", &user).await?.assert_ok();
    Ok(())
}

#[laravel::test(app = gated)]
async fn disabled_in_demo_does_nothing_outside_demo_mode(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let admin = User::factory().admin().create().await?;

    get(&app, "/api/test/demo", &user).await?.assert_ok();
    get(&app, "/api/test/demo-strict", &user).await?.assert_ok();
    get(&app, "/api/test/demo-only", &user).await?.assert_status(403);
    get(&app, "/api/test/demo-only", &admin).await?.assert_ok();
    Ok(())
}

fn legacy_script() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/license/legacy.php")
}

/// A license PHP's factory wrote decrypts in Rust, and one Rust's license service saved after a
/// validation reads in PHP with the same key, hash, instance, customer and dates.
#[laravel::test]
async fn php_and_rust_read_each_others_licenses(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_license_php_rust") else {
        return Ok(());
    };
    let written: Value = serde_json::from_str(&shared.php(&legacy_script(), &["write"], ""))?;

    let rust = shared.app();
    let (php_row, rust_id) = rust
        .scope(async || -> laravel::Result<(License, i64)> {
            let php_row = License::find_or_fail(written["id"].as_i64().unwrap()).await?;
            let _http = client::fake().with("*/licenses/validate", validated()).prevent_stray_requests();
            let status = LicenseService::status(false).await?;
            Ok((php_row, status.license_id.unwrap()))
        })
        .await?;
    assert_eq!(php_row.key.0, "php-written-license-key");
    assert_eq!(php_row.decoded_instance().unwrap().id, written["instance_id"].as_str().unwrap());
    assert_ne!(rust_id, php_row.id);

    let read: Value =
        serde_json::from_str(&shared.php(&legacy_script(), &["read"], &json!({ "id": rust_id }).to_string()))?;
    assert_eq!(
        read,
        json!({
            "key": "38b1460a-5104-4067-a91d-77b872934d51",
            "hash": read["hash"],
            "instance": {
                "id": "47596ad9-a811-4ebf-ac8a-03fc7b6d2a17",
                "name": "Test",
                "created_at": "2021-04-06 14:08:46",
            },
            "meta": {
                "customer_id": "6",
                "customer_name": "Luke Skywalker",
                "customer_email": "luke@skywalker.com",
            },
            "created_at": "2021-03-25 11:10:18",
            "expires_at": "2022-03-25 11:10:18",
            "hash_matches": true,
        })
    );
    Ok(())
}

fn sha1(value: &str) -> String {
    use sha1::Digest;
    sha1::Sha1::digest(value.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
