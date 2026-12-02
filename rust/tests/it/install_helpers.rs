//! The shared install helpers (#193): the hooks registry (tests/Unit/Hooks/HookRegistryTest.php
//! and HookHelpersTest.php), the build ID (tests/Unit/Services/BuildIdentifierTest.php), the
//! branding read (the getBranding cases of tests/Integration/Services/SettingServiceTest.php and
//! tests/Integration/KoelPlus/Services/SettingServiceTest.php), the latest version, and settings
//! Rust writes as PHP reads and audits them.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use app::enums::Edition;
use app::helpers::{TestableIdentifier, Ulid, cache_key, image_storage_url, koel_version};
use app::hooks::{self, Action, DEFAULT_PRIORITY, Filter, HookRegistry};
use app::models::{Audit, Organization, Setting, User};
use app::services::license::LicenseStatus;
use app::services::{application_information_service, build_identifier, setting_service};
use app::testing::SharedDatabase;
use app::values::Branding;
use laravel::cache;
use laravel::foundation::ApplicationBuilder;
use laravel::http::client;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

// HookRegistryTest

#[test]
fn return_the_value_untouched_when_nobody_filters() {
    let registry = HookRegistry::new();

    assert_eq!(
        registry.apply_filters(Filter::INITIAL_DATA_FETCHED, json!({ "foo": "bar" }), &()),
        json!({ "foo": "bar" })
    );
}

#[test]
fn let_a_filter_change_the_value() {
    let registry = HookRegistry::new();
    registry.add_filter(Filter::INITIAL_DATA_FETCHED, DEFAULT_PRIORITY, |mut data: Value, _: &()| {
        data["added"] = json!(true);
        data
    });

    assert_eq!(
        registry.apply_filters(Filter::INITIAL_DATA_FETCHED, json!({ "foo": "bar" }), &()),
        json!({ "foo": "bar", "added": true })
    );
}

#[test]
fn hand_each_filter_what_the_previous_one_returned() {
    let registry = HookRegistry::new();
    registry.add_filter(Filter::INITIAL_DATA_FETCHED, DEFAULT_PRIORITY, |mut data: Vec<(String, i64)>, _: &()| {
        data.push(("first".into(), 1));
        data
    });
    registry.add_filter(Filter::INITIAL_DATA_FETCHED, DEFAULT_PRIORITY, |mut data: Vec<(String, i64)>, _: &()| {
        let first = data[0].1;
        data.push(("second".into(), first + 1));
        data
    });

    assert_eq!(
        registry.apply_filters(Filter::INITIAL_DATA_FETCHED, Vec::<(String, i64)>::new(), &()),
        [("first".to_owned(), 1), ("second".to_owned(), 2)]
    );
}

#[test]
fn run_filters_in_priority_order() {
    let registry = HookRegistry::new();
    registry.add_filter(Filter::INITIAL_DATA_FETCHED, 20, |order: String, _: &()| format!("{order} late"));
    registry.add_filter(Filter::INITIAL_DATA_FETCHED, 5, |order: String, _: &()| format!("{order} early"));
    // Same priority: in the order they were added.
    registry.add_filter(Filter::INITIAL_DATA_FETCHED, 20, |order: String, _: &()| format!("{order} later"));

    assert_eq!(
        registry.apply_filters(Filter::INITIAL_DATA_FETCHED, "start".to_owned(), &()),
        "start early late later"
    );
}

#[test]
fn pass_the_extra_arguments_to_every_filter() {
    let registry = HookRegistry::new();
    registry.add_filter(Filter::INITIAL_DATA_FETCHED, DEFAULT_PRIORITY, |value: String, suffix: &str| {
        format!("{value} {suffix}")
    });

    assert_eq!(
        registry.apply_filters(Filter::INITIAL_DATA_FETCHED, "value".to_owned(), "suffix"),
        "value suffix"
    );
}

#[test]
fn run_every_action_in_priority_order() {
    let registry = HookRegistry::new();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let late = Arc::clone(&calls);
    registry.add_action(Action::APPLICATION_BOOTED, 20, move |_: &()| late.lock().unwrap().push("late"));
    let early = Arc::clone(&calls);
    registry.add_action(Action::APPLICATION_BOOTED, 5, move |_: &()| early.lock().unwrap().push("early"));

    registry.do_action(Action::APPLICATION_BOOTED, &());

    assert_eq!(*calls.lock().unwrap(), ["early", "late"]);
}

#[test]
fn pass_the_arguments_to_every_action() {
    let registry = HookRegistry::new();
    let received = Arc::new(Mutex::new(None));
    let sink = Arc::clone(&received);
    registry.add_action(Action::APPLICATION_BOOTED, DEFAULT_PRIORITY, move |what: &str| {
        *sink.lock().unwrap() = Some(what.to_owned());
    });

    registry.do_action(Action::APPLICATION_BOOTED, "booted");

    assert_eq!(received.lock().unwrap().as_deref(), Some("booted"));
}

#[test]
fn do_nothing_when_nobody_listens_to_an_action() {
    HookRegistry::new().do_action(Action::APPLICATION_BOOTED, &());
}

#[test]
fn remove_one_filter_and_leave_the_others() {
    let registry = HookRegistry::new();
    let handle = registry.add_filter(Filter::INITIAL_DATA_FETCHED, DEFAULT_PRIORITY, |mut data: Vec<String>, _: &()| {
        data.push("removed".into());
        data
    });
    registry.add_filter(Filter::INITIAL_DATA_FETCHED, DEFAULT_PRIORITY, |mut data: Vec<String>, _: &()| {
        data.push("kept".into());
        data
    });

    registry.remove_filter(&handle);

    assert_eq!(registry.apply_filters(Filter::INITIAL_DATA_FETCHED, Vec::<String>::new(), &()), ["kept"]);
}

#[test]
fn remove_one_action_and_leave_the_others() {
    let registry = HookRegistry::new();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let removed = Arc::clone(&calls);
    let handle = registry.add_action(Action::APPLICATION_BOOTED, DEFAULT_PRIORITY, move |_: &()| {
        removed.lock().unwrap().push("removed");
    });
    let kept = Arc::clone(&calls);
    registry.add_action(Action::APPLICATION_BOOTED, DEFAULT_PRIORITY, move |_: &()| {
        kept.lock().unwrap().push("kept");
    });

    registry.remove_action(&handle);
    registry.do_action(Action::APPLICATION_BOOTED, &());

    assert_eq!(*calls.lock().unwrap(), ["kept"]);
}

#[test]
fn filter_and_act_through_custom_hook_names() {
    let registry = HookRegistry::new();
    registry.add_filter("plugin-payload", DEFAULT_PRIORITY, |value: i64, _: &()| value + 1);
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    registry.add_action("plugin-event", DEFAULT_PRIORITY, move |_: &()| {
        counter.fetch_add(1, Ordering::SeqCst);
    });

    assert_eq!(registry.apply_filters("plugin-payload", 1_i64, &()), 2);
    registry.do_action("plugin-event", &());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn keep_an_action_apart_from_a_filter_of_the_same_name() {
    let registry = HookRegistry::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    registry.add_action("shared-name", DEFAULT_PRIORITY, move |_: &()| {
        counter.fetch_add(1, Ordering::SeqCst);
    });

    assert_eq!(registry.apply_filters("shared-name", "kept".to_owned(), &()), "kept");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[laravel::test]
async fn remove_a_filter_without_touching_an_action_that_shares_its_name_and_id(_app: Application) -> laravel::Result<()> {
    Ulid::freeze(None);
    let registry = HookRegistry::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let action = registry.add_action("shared-name", DEFAULT_PRIORITY, move |_: &()| {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    let filter = registry.add_filter("shared-name", DEFAULT_PRIORITY, |data: Value, _: &()| data);
    assert_eq!(action, filter);

    registry.remove_filter(&filter);
    registry.do_action("shared-name", &());

    assert_eq!(calls.load(Ordering::SeqCst), 1);
    Ok(())
}

#[test]
fn skip_a_callback_registered_for_other_types() {
    // PHP throws a TypeError; Rust skips the callback and logs it.
    let registry = HookRegistry::new();
    registry.add_filter(Filter::INITIAL_DATA_FETCHED, DEFAULT_PRIORITY, |value: i64, _: &()| value + 1);
    registry.add_filter(Filter::INITIAL_DATA_FETCHED, DEFAULT_PRIORITY, |value: String, _: &()| format!("{value}!"));

    assert_eq!(
        registry.apply_filters(Filter::INITIAL_DATA_FETCHED, "kept".to_owned(), &()),
        "kept!"
    );
}

// HookHelpersTest: the helpers reach the application's registry, which each test's application
// has its own of.

#[laravel::test]
async fn filter_and_act_through_the_helpers(_app: Application) -> laravel::Result<()> {
    hooks::add_filter(Filter::INITIAL_DATA_FETCHED, DEFAULT_PRIORITY, |mut data: Value, _: &()| {
        data["added"] = json!(true);
        data
    })
    .await?;
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    hooks::add_action(Action::APPLICATION_BOOTED, DEFAULT_PRIORITY, move |_: &()| {
        counter.fetch_add(1, Ordering::SeqCst);
    })
    .await?;

    assert_eq!(
        hooks::apply_filters(Filter::INITIAL_DATA_FETCHED, json!({}), &()).await,
        json!({ "added": true })
    );
    hooks::do_action(Action::APPLICATION_BOOTED, &()).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    Ok(())
}

#[laravel::test]
async fn remove_hooks_through_the_helpers(_app: Application) -> laravel::Result<()> {
    let filter = hooks::add_filter(Filter::INITIAL_DATA_FETCHED, DEFAULT_PRIORITY, |_: Value, _: &()| {
        json!({ "replaced": true })
    })
    .await?;
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let action = hooks::add_action(Action::APPLICATION_BOOTED, DEFAULT_PRIORITY, move |_: &()| {
        counter.fetch_add(1, Ordering::SeqCst);
    })
    .await?;

    hooks::remove_filter(&filter).await;
    hooks::remove_action(&action).await;

    assert_eq!(
        hooks::apply_filters(Filter::INITIAL_DATA_FETCHED, json!({ "kept": true }), &()).await,
        json!({ "kept": true })
    );
    hooks::do_action(Action::APPLICATION_BOOTED, &()).await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    Ok(())
}

#[tokio::test]
async fn hooks_do_nothing_outside_an_application() {
    assert_eq!(
        hooks::apply_filters(Filter::INITIAL_DATA_FETCHED, 1_i64, &()).await,
        1
    );
    hooks::do_action(Action::APPLICATION_BOOTED, &()).await;
}

// BuildIdentifierTest

#[tokio::test]
async fn build_id_is_what_the_build_wrote_unless_missing_empty_or_hot() {
    let public = tempfile::tempdir().unwrap();
    let public = public.path();
    std::fs::create_dir_all(public.join("build")).unwrap();

    assert_eq!(build_identifier::get_id(public).await, None);

    std::fs::write(public.join("build/build-id"), "").unwrap();
    assert_eq!(build_identifier::get_id(public).await, None);
    std::fs::write(public.join("build/build-id"), "  \n").unwrap();
    assert_eq!(build_identifier::get_id(public).await, None);

    std::fs::write(public.join("build/build-id"), "61b52f5f215511f5\n").unwrap();
    assert_eq!(
        build_identifier::get_id(public).await.as_deref(),
        Some("61b52f5f215511f5")
    );

    std::fs::write(public.join("hot"), "http://localhost:5173").unwrap();
    assert_eq!(build_identifier::get_id(public).await, None);
}

// SettingServiceTest's getBranding cases

async fn save_test_branding() -> laravel::Result<()> {
    let branding = Branding::make(Some("Test Branding"), Some("test-logo.png"), Some("test-cover.png"));
    Setting::set(
        "branding",
        branding,
        Some(&Organization::default_organization().await?),
    )
    .await
}

#[laravel::test]
async fn community_branding_is_the_app_name_even_with_a_branding_setting(app: Application) -> laravel::Result<()> {
    app.swap_as(Arc::new(Edition::Community) as Arc<dyn LicenseStatus>);
    let organization = Organization::default_organization().await?;
    let app_name = Branding {
        name: "Koel".into(),
        logo: None,
        cover: None,
    };

    assert_eq!(setting_service::get_branding(&organization).await?, app_name);
    save_test_branding().await?;
    assert_eq!(setting_service::get_branding(&organization).await?, app_name);
    assert_eq!(setting_service::koel_branding().await?, app_name);
    Ok(())
}

#[laravel::test]
async fn plus_branding_is_the_organizations_setting(app: Application) -> laravel::Result<()> {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
    let organization = Organization::default_organization().await?;

    let branding = setting_service::get_branding(&organization).await?;
    assert_eq!((branding.name.as_str(), branding.logo, branding.cover), ("Koel", None, None));

    save_test_branding().await?;

    let expected = Branding {
        name: "Test Branding".into(),
        logo: image_storage_url(Some("test-logo.png")),
        cover: image_storage_url(Some("test-cover.png")),
    };
    assert!(expected.logo.as_deref().is_some_and(|url| url.starts_with("http")));
    assert_eq!(setting_service::get_branding(&organization).await?, expected);
    assert_eq!(setting_service::koel_branding().await?, expected);

    // File names saved as they are (not through Branding) come back as their URLs too; URLs and
    // a missing name don't change.
    Setting::set(
        "branding",
        json!({ "name": null, "logo": "https://cdn.koel.test/logo.png", "cover": "test-cover.png" }),
        Some(&organization),
    )
    .await?;
    assert_eq!(
        setting_service::get_branding(&organization).await?,
        Branding {
            name: "Koel".into(),
            logo: Some("https://cdn.koel.test/logo.png".into()),
            cover: image_storage_url(Some("test-cover.png")),
        }
    );
    Ok(())
}

// ApplicationInformationService

#[laravel::test]
async fn latest_version_is_githubs_newest_tag_kept_a_day(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with(
            application_information_service::TAGS_URL,
            client::response().json(json!([{ "name": "v10.2.0" }, { "name": "v10.1.0" }])),
        )
        .prevent_stray_requests();

    assert_eq!(application_information_service::get_latest_version_number().await?, "v10.2.0");
    assert_eq!(application_information_service::get_latest_version_number().await?, "v10.2.0");

    http.assert_sent_count(1);
    assert_eq!(
        cache::get::<String>(&cache_key(&[&"latest version number"])).await?.as_deref(),
        Some("v10.2.0")
    );
    Ok(())
}

async fn latest_version_when_github_answers(answer: impl Into<client::FakeHandler>) -> laravel::Result<String> {
    let _http = client::fake()
        .with(application_information_service::TAGS_URL, answer)
        .prevent_stray_requests();

    application_information_service::get_latest_version_number().await
}

#[laravel::test]
async fn latest_version_falls_back_to_the_running_one_on_a_server_error(_app: Application) -> laravel::Result<()> {
    let answer = client::response().json(json!([{ "name": "v99.0.0" }])).status(500);
    assert_eq!(latest_version_when_github_answers(answer).await?, koel_version());
    Ok(())
}

#[laravel::test]
async fn latest_version_falls_back_to_the_running_one_without_a_connection(_app: Application) -> laravel::Result<()> {
    assert_eq!(
        latest_version_when_github_answers(client::failed_connection()).await?,
        koel_version()
    );
    Ok(())
}

#[laravel::test]
async fn latest_version_falls_back_to_the_running_one_on_an_unexpected_answer(_app: Application) -> laravel::Result<()> {
    assert_eq!(latest_version_when_github_answers(client::response().json(json!([]))).await?, koel_version());
    Ok(())
}

#[laravel::test]
async fn latest_version_falls_back_to_the_running_one_on_a_body_that_is_not_json(_app: Application) -> laravel::Result<()> {
    assert_eq!(
        latest_version_when_github_answers(client::response().body("rate limited")).await?,
        koel_version()
    );
    Ok(())
}

// Settings Rust writes, as PHP reads and audits them

#[derive(serde::Deserialize)]
struct SetSetting {
    key: String,
    value: Value,
    organization_id: Option<String>,
    user_id: i64,
}

fn with_setting_route(app: ApplicationBuilder) -> ApplicationBuilder {
    app.with_env("APP_URL", "http://localhost").with_routing(|routing, _| {
        routing.api(|route| {
            route.post("/test/settings", async |request: Request| -> laravel::Result<StatusCode> {
                let set: SetSetting = serde_json::from_value(request.json::<Value>()?)?;
                laravel::context::add("user_id", set.user_id);
                let organization = match set.organization_id {
                    Some(id) => Some(Organization::find_or_fail(id).await?),
                    None => None,
                };
                Setting::set(&set.key, set.value, organization.as_ref()).await?;
                Ok(StatusCode::NO_CONTENT)
            });
        });
    })
}

fn legacy_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/settings/legacy.php")
}

/// The audit rows of one setting as both sides print them: every column but `id` and the
/// timestamps.
async fn setting_audits(setting_id: i64) -> laravel::Result<Vec<Value>> {
    let audits = Audit::query()
        .filter(Audit::auditable_type.eq("App\\Models\\Setting"))
        .filter(Audit::auditable_id.eq(setting_id.to_string()))
        .order_by(Audit::id.asc())
        .get()
        .await?;
    let mut rows = Vec::new();

    for audit in audits {
        rows.push(json!({
            "user_type": audit.user_type,
            "user_id": audit.user_id,
            "event": audit.event,
            "auditable_type": audit.auditable_type,
            "auditable_id": audit.auditable_id,
            "old_values": audit.old_values,
            "new_values": audit.new_values,
            "url": audit.url,
            "ip_address": audit.ip_address().await?.map(|ip| ip.to_string()),
            "user_agent": audit.user_agent,
            "tags": audit.tags,
        }));
    }

    Ok(rows)
}

/// `rows` with the setting's own ID and key blanked, so two settings compare.
fn without_setting_id(rows: &Value, setting_id: &str, key: &str) -> Value {
    let text = serde_json::to_string(rows).unwrap();
    let text = text
        .replace(key, "KEY")
        .replace(&format!("\"auditable_id\":\"{setting_id}\""), "\"auditable_id\":\"SETTING\"")
        .replace(&format!("\\\"id\\\":{setting_id}"), "\\\"id\\\":SETTING");

    serde_json::from_str(&text).unwrap()
}

#[laravel::test]
async fn settings_rust_writes_read_back_and_are_audited_as_in_php(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_install_helpers") else {
        return Ok(());
    };
    let rust = with_setting_route(shared.configure()).create();
    let first = json!({ "name": "Ágætis \"byrjun\" / koel", "logo": null, "cover": "https://cdn.koel.test/c.png" });
    let second = json!({ "name": "Little Bird", "logo": "logo.webp", "cover": null });
    let url = "http://localhost/api/test/settings";

    let (organization, admin) = rust
        .scope(async || {
            let admin = User::query()
                .filter(User::email.eq("admin@koel.test"))
                .first_or_fail()
                .await?;
            Ok::<_, laravel::Error>((Organization::default_organization().await?.id, admin.id))
        })
        .await?;

    // Rust creates then updates an organization's setting during a request, and an install-wide
    // one...
    let rust_rows = rust
        .scope(async || {
            for (key, value, organization_id) in [
                ("rust-branding", &first, Some(&organization)),
                ("rust-branding", &second, Some(&organization)),
                ("rust-media-path", &json!("/var/media/ünïcode"), None),
            ] {
                rust.post("/api/test/settings")
                    .with_ip([10, 1, 2, 3])
                    .header("x-forwarded-for", "203.0.113.9")
                    .header("user-agent", "Setting test/1.0")
                    .json(json!({ "key": key, "value": value, "organization_id": organization_id, "user_id": admin }))
                    .await
                    .assert_no_content();
            }

            let setting = Setting::query()
                .filter(Setting::key.eq("rust-branding"))
                .first_or_fail()
                .await?;
            Ok::<_, laravel::Error>((setting.id, Value::Array(setting_audits(setting.id).await?)))
        })
        .await?;

    // ...and PHP does the same with its own key, then reads Rust's settings.
    let php: Value = serde_json::from_str(&shared.php(
        &legacy_script(),
        &[
            &organization,
            &admin.to_string(),
            url,
            "203.0.113.9",
            "Setting test/1.0",
        ],
        &serde_json::to_string(&json!([first, second]))?,
    ))?;

    assert_eq!(php["rust"]["branding"], second, "PHP reads Rust's organization setting");
    assert_eq!(php["rust"]["media_path"], json!("/var/media/ünïcode"), "PHP reads Rust's install-wide setting");

    let php_id = php["setting_id"].as_i64().unwrap().to_string();
    assert_eq!(
        without_setting_id(&rust_rows.1, &rust_rows.0.to_string(), "rust-branding"),
        without_setting_id(&php["audits"], &php_id, "php-branding"),
        "the audit rows"
    );

    // Rust reads what PHP wrote.
    let read = rust
        .scope(async || {
            let organization = Organization::find_or_fail(organization.clone()).await?;
            Setting::get("php-branding", Some(&organization)).await
        })
        .await?;
    assert_eq!(read, Some(second));
    Ok(())
}
