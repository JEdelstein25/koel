//! Activating and deactivating Koel Plus: the activate and deactivate cases of
//! tests/Integration/Services/License/LicenseServiceTest.php, ActivateLicenseCommandTest,
//! DeactivateLicenseCommandTest and CheckLicenseStatusCommandTest (with the output PHP's commands
//! print), `POST api/licenses/activate`, and PHP noticing a license Rust activated. The license
//! API is faked with tests/fixtures/lemonsqueezy; nothing calls the real one.

use std::path::Path;
use std::sync::Arc;

use app::enums::Edition;
use app::models::{License, User};
use app::services::license::{self, CACHE_KEY, LicenseService, LicenseStatus, ResolvedStatus, Status};
use app::services::token_manager;
use app::testing::{SharedDatabase, http_fixture, sent_path};
use laravel::cache;
use laravel::db::{self, col};
use laravel::http::Method;
use laravel::http::client;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const ACTIVATE: &str = "127.0.0.1:9/v1/licenses/activate";
const DEACTIVATE: &str = "127.0.0.1:9/v1/licenses/deactivate";
const VALIDATE: &str = "127.0.0.1:9/v1/licenses/validate";
const KEY: &str = "38b1460a-5104-4067-a91d-77b872934d51";
const POLAR_KEY: &str = "8F3C2A1E-6B4D-4E9F-A7C5-1D2E3F4A5B6C";

fn fixture(name: &str) -> client::FakeResponse {
    http_fixture(&format!("lemonsqueezy/{name}"))
}

/// The fixtures' store, 42, as PHP's tests configure it.
fn store_42() -> Application {
    app::testing::configure().with_env("KOEL_LICENSE_STORE_ID", "42").create()
}

async fn cached() -> laravel::Result<Option<ResolvedStatus>> {
    cache::get::<ResolvedStatus>(CACHE_KEY).await
}

/// A license of Luke Skywalker's, as PHP's factory makes one with that customer.
async fn lukes_license(key: &str) -> laravel::Result<License> {
    let mut license = License::factory().create().await?;
    let meta = app::models::LicenseMeta {
        customer_id: "6".into(),
        customer_name: "Luke Skywalker".into(),
        customer_email: "luke@skywalker.com".into(),
    };
    laravel::model::update!(license {
        key: app::crypt::SerializedString(key.to_owned()),
        meta: Some(meta.to_column()),
    })
    .await?;
    Ok(license)
}

#[laravel::test(app = store_42)]
async fn activate_license(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with(ACTIVATE, fixture("license-activated-successful.json"))
        .prevent_stray_requests();

    let license = LicenseService::activate(KEY).await?;

    assert_eq!(license.key.0, KEY);
    assert!(license.decoded_instance().is_some());
    let meta = license.decoded_meta().unwrap();
    assert_eq!(
        (meta.customer_id.as_str(), meta.customer_name.as_str(), meta.customer_email.as_str()),
        ("6", "Luke Skywalker", "luke@skywalker.com")
    );
    assert_eq!(
        cached().await?,
        Some(ResolvedStatus { status: Status::Valid, license_id: Some(license.id) })
    );
    http.assert_sent(|request| {
        *request.method() == Method::POST
            && sent_path(request) == "http://127.0.0.1:9/v1/licenses/activate"
            && request.data() == json!({ "license_key": KEY, "instance_name": "Koel Plus" })
    });
    Ok(())
}

#[laravel::test(app = store_42)]
async fn activate_polar_license(_app: Application) -> laravel::Result<()> {
    let _http = client::fake()
        .with(ACTIVATE, fixture("license-activated-on-polar.json"))
        .prevent_stray_requests();

    let license = LicenseService::activate(POLAR_KEY).await?;

    assert_eq!(license.key.0, POLAR_KEY);
    assert_eq!(license.decoded_instance().unwrap().id, "0b6f8c3e-5a2d-4f1b-9e7c-3d4a5b6c7d8e");
    assert_eq!(license.decoded_meta().unwrap().customer_id, "e2a4c6d8-1b3f-4a5c-9d7e-8f0a1b2c3d4e");
    assert_eq!(license.created.unwrap().strftime("%Y-%m-%d %H:%M:%S").to_string(), "2026-11-29 10:12:45");
    assert_eq!(license.expires_at, None);
    assert_eq!(license.short_key(), "****-1D2E3F4A5B6C");
    Ok(())
}

/// koel's own store is 62685; the fixtures come from store 42.
#[laravel::test]
async fn activate_license_fails_because_of_incorrect_store_id(_app: Application) -> laravel::Result<()> {
    for name in ["license-activated-successful.json", "license-activated-on-polar.json"] {
        let _http = client::fake().with(ACTIVATE, fixture(name)).prevent_stray_requests();

        let error = LicenseService::activate(KEY).await.unwrap_err();

        assert_eq!(error.message, "This license key is not from Koel’s official store.");
    }
    assert_eq!(License::query().count().await?, 0);
    assert_eq!(cached().await?, None);
    Ok(())
}

#[laravel::test]
async fn activate_license_fails_for_invalid_license_key(_app: Application) -> laravel::Result<()> {
    let _http = client::fake()
        .with(ACTIVATE, fixture("license-invalid.json").status(404))
        .prevent_stray_requests();

    assert_eq!(LicenseService::activate("invalid-key").await.unwrap_err().message, "license_key not found.");
    Ok(())
}

/// `fromRequestException`'s message for answers without a usable `error`, as PHP's commands
/// print them.
#[laravel::test]
async fn activation_errors_read_like_php(_app: Application) -> laravel::Result<()> {
    let cases = [
        (422, "Something went horrible wrong", "Unprocessable Entity (422) Response: Something went horrible wrong"),
        (400, r#"{"error": 5}"#, "5"),
        (400, r#"{"nope": 1}"#, ""),
        (400, r#"{"error": ["x"]}"#, r#"Bad Request (400) Response: {"error": ["x"]}"#),
        (504, "", ""),
    ];
    for (status, body, message) in cases {
        let _http = client::fake()
            .with(ACTIVATE, client::response().status(status).body(body))
            .prevent_stray_requests();

        assert_eq!(LicenseService::activate(KEY).await.unwrap_err().message, message, "{status} {body}");
    }
    Ok(())
}

#[laravel::test]
async fn deactivate_license(_app: Application) -> laravel::Result<()> {
    let license = License::factory().create().await?;
    let instance_id = license.decoded_instance().unwrap().id;
    cache::put(CACHE_KEY, ResolvedStatus { status: Status::Valid, license_id: Some(license.id) }, 1.week()).await?;
    let http = client::fake()
        .with(DEACTIVATE, fixture("license-deactivated-successful.json").status(404))
        .prevent_stray_requests();

    LicenseService::deactivate(&license).await?;

    assert!(License::find(license.id).await?.is_none());
    assert_eq!(cached().await?, None);
    http.assert_sent(|request| {
        sent_path(request) == "http://127.0.0.1:9/v1/licenses/deactivate"
            && request.data() == json!({ "license_key": license.key.0.clone(), "instance_id": instance_id })
    });
    Ok(())
}

/// The API confirming the deactivation deletes the license too; one it doesn't confirm stays.
#[laravel::test]
async fn deactivate_license_follows_the_api_answer(_app: Application) -> laravel::Result<()> {
    let license = License::factory().create().await?;
    let _http = client::fake()
        .with(DEACTIVATE, fixture("license-deactivated-successful.json"))
        .prevent_stray_requests();
    LicenseService::deactivate(&license).await?;
    assert!(License::find(license.id).await?.is_none());

    let kept = License::factory().create().await?;
    let _http = client::fake()
        .with(DEACTIVATE, client::response().json(json!({ "deactivated": false })))
        .prevent_stray_requests();
    LicenseService::deactivate(&kept).await?;
    assert!(License::find(kept.id).await?.is_some());
    Ok(())
}

#[laravel::test]
async fn deactivate_license_handles_leftover_records(_app: Application) -> laravel::Result<()> {
    let license = License::factory().create().await?;
    let _http = client::fake()
        .with(DEACTIVATE, client::response().status(404))
        .prevent_stray_requests();

    LicenseService::deactivate(&license).await?;

    assert!(License::find(license.id).await?.is_none());
    Ok(())
}

#[laravel::test]
async fn deactivate_license_fails(_app: Application) -> laravel::Result<()> {
    let license = License::factory().create().await?;
    let _http = client::fake()
        .with(DEACTIVATE, client::response().status(422).body("Something went horrible wrong"))
        .prevent_stray_requests();

    let error = LicenseService::deactivate(&license).await.unwrap_err();

    assert_eq!(error.to_string(), "Unprocessable Entity (422) Response: Something went horrible wrong");
    assert!(License::find(license.id).await?.is_some());
    Ok(())
}

#[laravel::test(app = store_42)]
async fn activating_refreshes_the_resolved_status(_app: Application) -> laravel::Result<()> {
    let _http = client::fake()
        .with(ACTIVATE, fixture("license-activated-successful.json"))
        .prevent_stray_requests();

    assert!(!license::is_plus().await?);
    LicenseService::activate(KEY).await?;
    assert!(license::is_plus().await?);
    Ok(())
}

#[laravel::test]
async fn deactivating_refreshes_the_resolved_status(_app: Application) -> laravel::Result<()> {
    let license = License::factory().create().await?;
    cache::put(CACHE_KEY, ResolvedStatus { status: Status::Valid, license_id: Some(license.id) }, 1.week()).await?;
    let _http = client::fake()
        .with(DEACTIVATE, client::response().status(404))
        .prevent_stray_requests();

    assert!(license::is_plus().await?);
    LicenseService::deactivate(&license).await?;
    assert!(!license::is_plus().await?);
    Ok(())
}

// ---------------------------------------------------------------------------- PHP's cached status

fn php_database_cache() -> Application {
    app::testing::configure()
        .with_env("KOEL_LICENSE_STORE_ID", "42")
        .with_env("CACHE_DRIVER", "database")
        .create()
}

/// With PHP's `database` store, activating and deactivating delete PHP's `laravellicense_status`
/// row and leave the others.
#[laravel::test(app = php_database_cache)]
async fn activation_forgets_php_cached_status_in_the_database(_app: Application) -> laravel::Result<()> {
    let put = async |key: &str| {
        db::table("cache")
            .insert(db::values! { key: key, value: "s:1:\"x\";", expiration: laravel::now() })
            .await
    };
    let has = async |key: &str| -> laravel::Result<bool> {
        Ok(db::table("cache").filter(col("key").eq(key)).count().await? > 0)
    };
    let _http = client::fake()
        .with(ACTIVATE, fixture("license-activated-successful.json"))
        .with(DEACTIVATE, client::response().status(404))
        .prevent_stray_requests();

    put("laravellicense_status").await?;
    put("laravelsomething_else").await?;
    let license = LicenseService::activate(KEY).await?;
    assert!(!has("laravellicense_status").await?);
    assert!(has("laravelsomething_else").await?);

    put("laravellicense_status").await?;
    LicenseService::deactivate(&license).await?;
    assert!(!has("laravellicense_status").await?);
    Ok(())
}

fn php_redis_cache() -> Application {
    app::testing::configure()
        .with_env("KOEL_LICENSE_STORE_ID", "42")
        .with_env("CACHE_DRIVER", "redis")
        .with_env("REDIS_PREFIX", "koel_license_activation_test_")
        .create()
}

/// With PHP's `redis` store, the key under `REDIS_PREFIX` on the `default` connection, as
/// phpredis writes `koel_database_laravellicense_status` by default.
#[laravel::test(app = php_redis_cache)]
async fn activation_forgets_php_cached_status_in_redis(_app: Application) -> laravel::Result<()> {
    if std::net::TcpStream::connect(("127.0.0.1", 6379)).is_err() {
        eprintln!("skipped: no Redis on 127.0.0.1:6379");
        return Ok(());
    }
    const PHP_KEY: &str = "koel_license_activation_test_laravellicense_status";
    let _http = client::fake()
        .with(ACTIVATE, fixture("license-activated-successful.json"))
        .prevent_stray_requests();

    laravel::redis::set(PHP_KEY, "x").await?;
    LicenseService::activate(KEY).await?;

    assert!(!laravel::redis::exists(PHP_KEY).await?);
    cache::forget(CACHE_KEY).await?;
    Ok(())
}

// ---------------------------------------------------------------------------- commands

#[laravel::test(app = store_42)]
async fn activate_a_license_command(app: Application) -> laravel::Result<()> {
    let _http = client::fake()
        .with(ACTIVATE, fixture("license-activated-on-polar.json"))
        .prevent_stray_requests();

    let result = app.command(&format!("koel:license:activate {POLAR_KEY}")).await;

    result.assert_successful();
    assert_eq!(
        result.output(),
        "\n   INFO  Activating license….  \n\n [OK] Koel Plus activated! All Plus features are now available.                 \n\n  License Key .............................................. ****-1D2E3F4A5B6C  \n  Registered To ................................ Leia Organa <leia@organa.com>  \n  Expires On ...................................................... Never ever  \n\n"
    );
    assert_eq!(result.error_output(), "");
    Ok(())
}

#[laravel::test]
async fn handle_activation_failure_command(app: Application) {
    let _http = client::fake()
        .with(ACTIVATE, fixture("license-invalid.json").status(404))
        .prevent_stray_requests();

    let result = app.command("koel:license:activate invalid-key").await;

    result.assert_exit_code(1);
    assert_eq!(
        result.output(),
        "\n   INFO  Activating license….  \n\n   ERROR  license_key not found.  \n\n"
    );
}

#[laravel::test]
async fn deactivate_a_license_command(app: Application) -> laravel::Result<()> {
    let license = License::factory().create().await?;
    cache::put(CACHE_KEY, ResolvedStatus { status: Status::Valid, license_id: Some(license.id) }, 1.week()).await?;
    let _http = client::fake()
        .with(DEACTIVATE, fixture("license-deactivated-successful.json"))
        .prevent_stray_requests();

    let result = app
        .command("koel:license:deactivate")
        .expects_confirmation("Are you sure you want to deactivate your Koel Plus license?", true)
        .await;

    result.assert_successful();
    assert_eq!(
        result.output(),
        "\n   INFO  Deactivating your license….  \n\n   INFO  Koel Plus has been deactivated. Plus features are now disabled.  \n\n"
    );
    assert!(License::find(license.id).await?.is_none());
    Ok(())
}

#[laravel::test]
async fn abort_when_user_declines_confirmation(app: Application) -> laravel::Result<()> {
    let license = License::factory().create().await?;
    cache::put(CACHE_KEY, ResolvedStatus { status: Status::Valid, license_id: Some(license.id) }, 1.week()).await?;
    let http = client::fake().prevent_stray_requests();

    let result = app
        .command("koel:license:deactivate")
        .expects_confirmation("Are you sure you want to deactivate your Koel Plus license?", false)
        .await;

    result.assert_successful();
    assert_eq!(
        result.output(),
        "\n [WARNING] License deactivation aborted.                                        \n\n"
    );
    http.assert_nothing_sent();
    assert!(License::find(license.id).await?.is_some());
    Ok(())
}

#[laravel::test]
async fn handle_no_active_license(app: Application) {
    let http = client::fake().prevent_stray_requests();

    let result = app.command("koel:license:deactivate").await;

    result.assert_successful();
    assert_eq!(result.output(), "\n   WARN  No active Plus license found.  \n\n");
    http.assert_nothing_sent();
}

#[laravel::test]
async fn handle_deactivation_failure(app: Application) -> laravel::Result<()> {
    let license = License::factory().create().await?;
    cache::put(CACHE_KEY, ResolvedStatus { status: Status::Valid, license_id: Some(license.id) }, 1.week()).await?;
    let _http = client::fake()
        .with(DEACTIVATE, client::response().status(500).body("API error"))
        .prevent_stray_requests();

    let result = app
        .command("koel:license:deactivate")
        .expects_confirmation("Are you sure you want to deactivate your Koel Plus license?", true)
        .await;

    result.assert_exit_code(1);
    assert_eq!(
        result.output(),
        "\n   INFO  Deactivating your license….  \n\n   ERROR  Failed to deactivate Koel Plus: Internal Server Error (500) Response: API error.  \n\n"
    );
    assert!(License::find(license.id).await?.is_some());
    Ok(())
}

const CHECKING: &str = "\n   INFO  Checking your Koel Plus license status….  \n";

#[laravel::test]
async fn show_valid_license_status(app: Application) -> laravel::Result<()> {
    lukes_license("aaaa-bbbb-cccc-dddd").await?;
    // Valid in the cache: the command asks the API anyway.
    let http = client::fake().with(VALIDATE, fixture("license-validated-successful.json")).prevent_stray_requests();

    let result = app.command("koel:license:status").await;

    result.assert_successful();
    assert_eq!(
        result.output(),
        format!(
            "{CHECKING}\n [OK] You have a valid Koel Plus license. All Plus features are enabled.        \n\n  License Key .............................................. ****-77b872934d51  \n  Registered To .......................... Luke Skywalker <luke@skywalker.com>  \n  Expires On ...................................................... Never ever  \n\n"
        )
    );
    http.assert_sent_count(1);
    Ok(())
}

#[laravel::test]
async fn show_no_license_status(app: Application) {
    let result = app.command("koel:license:status").await;

    result.assert_successful();
    assert_eq!(
        result.output(),
        format!("{CHECKING}\n   INFO  No license found. You can purchase one at https://koel.dev#plus.  \n\n")
    );
}

#[laravel::test]
async fn show_invalid_license_status(app: Application) -> laravel::Result<()> {
    License::factory().create().await?;
    let _http = client::fake().with(VALIDATE, client::response().status(404)).prevent_stray_requests();

    let result = app.command("koel:license:status").await;

    result.assert_successful();
    assert_eq!(
        result.output(),
        format!("{CHECKING}\n   ERROR  Your license is invalid. Plus features will not be available.  \n\n")
    );
    Ok(())
}

#[laravel::test]
async fn show_unknown_license_status(app: Application) -> laravel::Result<()> {
    License::factory().create().await?;
    let _http = client::fake().with(VALIDATE, client::response().status(503)).prevent_stray_requests();

    let result = app.command("koel:license:status").await;

    result.assert_successful();
    assert_eq!(
        result.output(),
        format!("{CHECKING}\n   WARN  Your license status is unknown. Please try again later.  \n\n")
    );
    Ok(())
}

#[laravel::test]
async fn warn_about_multiple_licenses(app: Application) -> laravel::Result<()> {
    License::factory().create().await?;
    License::factory().create().await?;
    let _http = client::fake().with(VALIDATE, client::response().status(404)).prevent_stray_requests();

    let result = app.command("koel:license:status").await;

    result.assert_successful();
    assert_eq!(
        result.output(),
        format!(
            "{CHECKING}\n   WARN  Multiple licenses found. This can cause unexpected behaviors.  \n\n   ERROR  Your license is invalid. Plus features will not be available.  \n\n"
        )
    );
    Ok(())
}

// ---------------------------------------------------------------------------- POST api/licenses/activate

async fn token(user: &User) -> laravel::Result<String> {
    Ok(token_manager::create_token(user, &["*"]).await?.plain_text_token)
}

async fn activate(app: &Application, user: &User, body: Value) -> laravel::Result<TestResponse> {
    Ok(app.post("/api/licenses/activate").token(token(user).await?).json(body).await)
}

#[laravel::test(app = store_42)]
async fn activate_through_the_api(app: Application) -> laravel::Result<()> {
    let admin = User::factory().admin().create().await?;
    let http = client::fake()
        .with(ACTIVATE, fixture("license-activated-successful.json"))
        .prevent_stray_requests();

    activate(&app, &admin, json!({ "key": format!(" {KEY} ") })).await?.assert_status(204);

    // TrimStrings: the API gets the key without the spaces.
    http.assert_sent(|request| request.data()["license_key"] == KEY);
    assert_eq!(License::query().count().await?, 1);
    assert_eq!(cached().await?.map(|status| status.status), Some(Status::Valid));
    Ok(())
}

#[laravel::test]
async fn only_those_who_manage_settings_activate(app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();

    for user in [User::factory().create().await?, User::factory().manager().create().await?] {
        let response = activate(&app, &user, json!({ "key": KEY })).await?;
        response.assert_status(403);
        assert_eq!(response.json(), json!({ "message": "This action is unauthorized." }));
    }
    app.post("/api/licenses/activate")
        .header("accept", "application/json")
        .json(json!({ "key": KEY }))
        .await
        .assert_status(401);
    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn activating_on_plus_is_forbidden(app: Application) -> laravel::Result<()> {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
    let admin = User::factory().admin().create().await?;
    let http = client::fake().prevent_stray_requests();

    activate(&app, &admin, json!({ "key": KEY })).await?.assert_status(403);
    http.assert_nothing_sent();
    Ok(())
}

/// The form request runs before the policy, so a user who may not activate gets the 422 first.
#[laravel::test]
async fn the_key_is_validated_first(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let required = json!({ "message": "The key field is required.", "errors": { "key": ["The key field is required."] } });
    let string = json!({ "message": "The key must be a string.", "errors": { "key": ["The key must be a string."] } });

    for (body, expected) in [
        (json!({}), &required),
        (json!({ "key": "  " }), &required),
        (json!({ "key": null }), &required),
        (json!({ "key": ["x"] }), &string),
        (json!({ "key": 42 }), &string),
    ] {
        let response = activate(&app, &user, body.clone()).await?;
        response.assert_status(422);
        assert_eq!(&response.json(), expected, "{body}");
    }
    Ok(())
}

/// PHP doesn't catch `FailedToActivateLicenseException`: a 500.
#[laravel::test]
async fn a_failed_activation_is_a_server_error(app: Application) -> laravel::Result<()> {
    let admin = User::factory().admin().create().await?;
    let _http = client::fake()
        .with(ACTIVATE, fixture("license-invalid.json").status(404))
        .prevent_stray_requests();

    activate(&app, &admin, json!({ "key": "invalid-key" })).await?.assert_status(500);
    assert_eq!(License::query().count().await?, 0);
    Ok(())
}

// ---------------------------------------------------------------------------- PHP and Rust

fn legacy_script() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/license/legacy.php")
}

/// PHP caches an invalid license as Community for a week. Rust activates a license, and PHP's
/// next request validates again and serves a `#[RequiresPlus]` route (`GET api/themes`) instead
/// of its 404, without waiting for its cache. Both use PHP's default `file` cache store, under
/// the repository's `storage/` (here a temporary one).
#[laravel::test]
async fn php_sees_a_license_rust_activated(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_license_activation_php_rust") else {
        return Ok(());
    };
    let base = tempfile::TempDir::new()?;
    std::fs::create_dir_all(base.path().join("rust"))?;
    let cache_path = base.path().join("storage/framework/cache/data");
    let cache_path = cache_path.to_string_lossy();
    let php = |step: &str| -> Value {
        serde_json::from_str(&shared.php(&legacy_script(), &[step, &cache_path], "")).unwrap()
    };

    assert_eq!(php("prime"), json!({ "plus": false, "themes": 404 }));

    let rust = shared
        .configure()
        .with_env("APP_BASE_PATH", base.path().join("rust").to_string_lossy())
        .with_env("CACHE_DRIVER", "file")
        .with_env("KOEL_LICENSE_STORE_ID", "42")
        .create();
    rust.command("migrate --force").await.assert_successful();
    rust.scope(async || -> laravel::Result<()> {
        let _http = client::fake()
            .with("*/licenses/activate", fixture("license-activated-successful.json"))
            .prevent_stray_requests();
        LicenseService::activate(KEY).await?;
        Ok(())
    })
    .await?;

    assert_eq!(php("check"), json!({ "plus": true, "themes": 200 }));
    Ok(())
}
