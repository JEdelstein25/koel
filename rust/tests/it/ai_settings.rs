//! Port of tests/Feature/AiSettingTest.php and tests/Feature/KoelPlus/AiSettingTest.php: `PUT
//! api/settings/ai` and `SettingService`'s AI settings.
//!
//! PHP's `GET api/data` assertions (`settings.ai`, `uses_ai`) are left out while PHP serves that
//! route, and so is `api/ai/prompt` (#145); the settings those payloads report are checked here
//! through `get_ai_settings`, `to_array_without_api_key` and `is_usable`.

use std::path::Path;
use std::sync::Arc;

use app::ai::Lab;
use app::models::{Audit, Organization, Setting, User};
use app::enums::Edition;
use app::services::license::LicenseStatus;
use app::services::setting_service::{self, AiSettings};
use app::services::token_manager;
use app::testing::SharedDatabase;
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::testing::TestResponse;
use serde_json::{Value, json};

fn plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

async fn update(app: &Application, user: &User, body: Value) -> laravel::Result<TestResponse> {
    let token = token_manager::create_token(user, &["*"]).await?.plain_text_token;
    Ok(app
        .put("/api/settings/ai")
        .token(token)
        .header("accept", "application/json")
        .json(body)
        .await)
}

async fn settings() -> laravel::Result<AiSettings> {
    setting_service::get_ai_settings(&Organization::default_organization().await?).await
}

async fn store(lab: Lab, key: &str) -> laravel::Result<()> {
    setting_service::update_ai_settings(&Organization::default_organization().await?, true, lab, Some(key)).await
}

#[laravel::test]
async fn not_accessible_in_community_license(app: Application) -> laravel::Result<()> {
    let admin = User::factory().admin().create().await?;

    update(&app, &admin, json!({ "enabled": true, "provider": "openai", "api_key": "sk-test" }))
        .await?
        .assert_not_found();
    assert_eq!(settings().await?, AiSettings::default());

    Ok(())
}

#[laravel::test]
async fn turn_on_the_assistant_with_a_key(app: Application) -> laravel::Result<()> {
    plus(&app);
    let admin = User::factory().admin().create().await?;

    update(&app, &admin, json!({ "enabled": true, "provider": "anthropic", "api_key": "sk-ant-test" }))
        .await?
        .assert_ok()
        .assert_exact_json(json!({ "enabled": true, "provider": "anthropic", "has_api_key": true }));

    assert_eq!(
        settings().await?,
        AiSettings {
            enabled: true,
            provider: Some(Lab::Anthropic),
            api_key: Some("sk-ant-test".into()),
        }
    );

    Ok(())
}

#[laravel::test]
async fn store_the_key_encrypted(app: Application) -> laravel::Result<()> {
    plus(&app);
    let admin = User::factory().admin().create().await?;

    update(&app, &admin, json!({ "enabled": true, "provider": "openai", "api_key": "sk-test" }))
        .await?
        .assert_ok();

    let stored = Setting::get("ai", Some(&Organization::default_organization().await?))
        .await?
        .unwrap();
    assert!(!stored.to_string().contains("sk-test"));
    assert_eq!(stored["enabled"], true);
    assert_eq!(stored["provider"], "openai");

    // The audit lists the new setting's attributes in the order PHP's `updateOrCreate` set them.
    let audit = Audit::query().filter(Audit::event.eq("created")).first_or_fail().await?;
    let new_values: serde_json::Map<String, Value> = serde_json::from_str(audit.new_values.as_deref().unwrap())?;
    assert_eq!(
        new_values.keys().collect::<Vec<_>>(),
        ["key", "organization_id", "value", "id"]
    );

    Ok(())
}

#[laravel::test]
async fn keep_the_stored_key_when_none_is_sent(app: Application) -> laravel::Result<()> {
    plus(&app);
    store(Lab::OpenAi, "sk-test").await?;
    let admin = User::factory().admin().create().await?;

    update(&app, &admin, json!({ "enabled": false, "provider": "openai" }))
        .await?
        .assert_ok()
        .assert_exact_json(json!({ "enabled": false, "provider": "openai", "has_api_key": true }));

    let settings = settings().await?;
    assert!(!settings.enabled);
    assert_eq!(settings.api_key.as_deref(), Some("sk-test"));

    Ok(())
}

#[laravel::test]
async fn require_a_key_to_turn_the_assistant_on_for_the_first_time(app: Application) -> laravel::Result<()> {
    plus(&app);
    let admin = User::factory().admin().create().await?;

    update(&app, &admin, json!({ "enabled": true, "provider": "openai" }))
        .await?
        .assert_unprocessable()
        .assert_json_path("errors", json!({ "api_key": ["The api key field is required."] }));

    Ok(())
}

#[laravel::test]
async fn require_a_new_key_when_the_provider_changes(app: Application) -> laravel::Result<()> {
    plus(&app);
    store(Lab::OpenAi, "sk-test").await?;
    let admin = User::factory().admin().create().await?;

    update(&app, &admin, json!({ "enabled": true, "provider": "anthropic" }))
        .await?
        .assert_unprocessable()
        .assert_json_path("errors", json!({ "api_key": ["The api key field is required."] }));

    // The same provider keeps the stored key, so none is needed.
    update(&app, &admin, json!({ "enabled": true, "provider": "openai" }))
        .await?
        .assert_ok();

    Ok(())
}

#[laravel::test]
async fn drop_the_stored_key_when_the_provider_changes_without_a_new_one(app: Application) -> laravel::Result<()> {
    plus(&app);
    store(Lab::OpenAi, "sk-test").await?;
    let admin = User::factory().admin().create().await?;

    update(&app, &admin, json!({ "enabled": false, "provider": "anthropic" }))
        .await?
        .assert_ok()
        .assert_exact_json(json!({ "enabled": false, "provider": "anthropic", "has_api_key": false }));

    let settings = settings().await?;
    assert_eq!(settings.provider, Some(Lab::Anthropic));
    assert_eq!(settings.api_key, None);

    Ok(())
}

#[laravel::test]
async fn treat_a_key_that_cannot_be_decrypted_as_missing(_app: Application) -> laravel::Result<()> {
    let organization = Organization::default_organization().await?;
    Setting::set(
        "ai",
        json!({ "enabled": true, "provider": "openai", "api_key": "not-encrypted" }),
        Some(&organization),
    )
    .await?;

    let settings = settings().await?;
    assert_eq!(settings.api_key, None);
    assert!(!settings.is_usable());

    Ok(())
}

#[laravel::test]
async fn accept_every_provider_that_needs_only_a_key(app: Application) -> laravel::Result<()> {
    plus(&app);
    let admin = User::factory().admin().create().await?;

    for provider in ["openai", "anthropic", "gemini", "deepseek", "groq", "mistral", "openrouter", "xai"] {
        update(&app, &admin, json!({ "enabled": true, "provider": provider, "api_key": "k-test" }))
            .await?
            .assert_ok()
            .assert_json_path("provider", provider);
    }

    Ok(())
}

#[laravel::test]
async fn refuse_a_provider_that_is_not_offered(app: Application) -> laravel::Result<()> {
    plus(&app);
    let admin = User::factory().admin().create().await?;

    // `ollama` is a laravel/ai lab, but not one of `AiSettings::PROVIDERS`.
    for provider in [json!("ollama"), json!("OpenAI"), json!(1), json!(["openai"])] {
        update(&app, &admin, json!({ "enabled": true, "provider": provider, "api_key": "x" }))
            .await?
            .assert_unprocessable()
            .assert_json_path("errors", json!({ "provider": ["The selected provider is invalid."] }));
    }
    assert_eq!(settings().await?, AiSettings::default());

    Ok(())
}

#[laravel::test]
async fn validate_every_field_the_way_php_does(app: Application) -> laravel::Result<()> {
    plus(&app);
    let admin = User::factory().admin().create().await?;

    for (body, errors) in [
        (
            json!({}),
            json!({
                "enabled": ["The enabled field is required."],
                "provider": ["The provider field is required."],
            }),
        ),
        // `"true"` isn't a boolean to Laravel, but PHP's `(bool)` turns the assistant on, so a key is
        // required too.
        (
            json!({ "enabled": "true", "provider": "openai" }),
            json!({
                "enabled": ["The enabled field must be true or false."],
                "api_key": ["The api key field is required."],
            }),
        ),
        (
            json!({ "enabled": 1.0, "provider": "openai", "api_key": "k" }),
            json!({ "enabled": ["The enabled field must be true or false."] }),
        ),
        (
            json!({ "enabled": false, "provider": "openai", "api_key": 123 }),
            json!({ "api_key": ["The api key must be a string."] }),
        ),
        (
            json!({ "enabled": false, "provider": "openai", "api_key": "k".repeat(501) }),
            json!({ "api_key": ["The api key may not be greater than 500 characters."] }),
        ),
        (
            json!({ "enabled": true, "provider": "openai", "api_key": [] }),
            json!({ "api_key": ["The api key must be a string.", "The api key field is required."] }),
        ),
    ] {
        update(&app, &admin, body)
            .await?
            .assert_unprocessable()
            .assert_json_path("errors", errors);
    }
    assert_eq!(settings().await?, AiSettings::default());

    // What PHP accepts: `0` and `"1"` as booleans, and the longest key.
    for (enabled, on) in [(json!(0), false), (json!("1"), true)] {
        update(&app, &admin, json!({ "enabled": enabled, "provider": "groq", "api_key": "k".repeat(500) }))
            .await?
            .assert_ok()
            .assert_exact_json(json!({ "enabled": on, "provider": "groq", "has_api_key": true }));
    }

    Ok(())
}

#[laravel::test]
async fn refuse_a_user_who_cannot_manage_settings(app: Application) -> laravel::Result<()> {
    plus(&app);

    for user in [User::factory().create().await?, User::factory().manager().create().await?] {
        update(&app, &user, json!({ "enabled": true, "provider": "openai", "api_key": "sk-test" }))
            .await?
            .assert_forbidden();
        // PHP validates before the controller checks the permission.
        update(&app, &user, json!({ "enabled": true, "provider": "ollama", "api_key": "sk-test" }))
            .await?
            .assert_unprocessable();
    }
    assert_eq!(settings().await?, AiSettings::default());

    Ok(())
}

#[laravel::test]
async fn tell_the_settings_without_the_key(_app: Application) -> laravel::Result<()> {
    store(Lab::Gemini, "gm-test").await?;

    let settings = settings().await?;
    assert_eq!(
        settings.to_array_without_api_key(),
        json!({ "enabled": true, "provider": "gemini", "has_api_key": true })
    );
    assert!(settings.is_usable());

    Ok(())
}

#[laravel::test]
async fn keep_each_organizations_settings_to_itself(app: Application) -> laravel::Result<()> {
    plus(&app);
    store(Lab::OpenAi, "sk-test").await?;
    let elsewhere = Organization::factory().create().await?;
    let carol = create!(User::factory().admin() { organization_id: elsewhere.id.clone() }).await?;

    assert!(!setting_service::get_ai_settings(&elsewhere).await?.is_usable());

    // Carol's organization has no key yet, so turning it on needs one.
    update(&app, &carol, json!({ "enabled": true, "provider": "openai" }))
        .await?
        .assert_unprocessable();
    update(&app, &carol, json!({ "enabled": true, "provider": "openai", "api_key": "carol-key" }))
        .await?
        .assert_ok();

    assert_eq!(
        setting_service::get_ai_settings(&elsewhere).await?.api_key.as_deref(),
        Some("carol-key")
    );
    assert_eq!(settings().await?.api_key.as_deref(), Some("sk-test"));

    Ok(())
}

fn legacy_script() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/php/ai_settings.php")
}

#[laravel::test]
async fn php_and_rust_read_each_others_settings(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_ai_settings") else {
        return Ok(());
    };
    let legacy = app::testing::legacy_php().expect("PHP and the legacy checkout");
    let legacy = legacy.to_str().expect("a UTF-8 path");
    let rust = shared.app();

    // PHP saves, Rust reads...
    shared.php(&legacy_script(), &[legacy, "set", "mistral", "php-saved-key/ü"], "");
    let read = rust.scope(async || settings().await).await?;
    assert_eq!(
        read,
        AiSettings {
            enabled: true,
            provider: Some(Lab::Mistral),
            api_key: Some("php-saved-key/ü".into()),
        }
    );

    // ...and Rust saves, PHP reads.
    rust.scope(async || {
        setting_service::update_ai_settings(&Organization::default_organization().await?, false, Lab::Xai, Some("rust-saved-key"))
            .await
    })
    .await?;
    let read: Value = serde_json::from_str(&shared.php(&legacy_script(), &[legacy, "get"], ""))?;
    assert_eq!(read, json!({ "enabled": false, "provider": "xai", "api_key": "rust-saved-key" }));

    // The same provider without a new key keeps the one PHP reads.
    rust.scope(async || {
        setting_service::update_ai_settings(&Organization::default_organization().await?, true, Lab::Xai, None).await
    })
    .await?;
    let read: Value = serde_json::from_str(&shared.php(&legacy_script(), &[legacy, "get"], ""))?;
    assert_eq!(read["api_key"], "rust-saved-key");

    Ok(())
}
