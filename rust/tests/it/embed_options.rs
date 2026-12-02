//! Encrypted embed options (`app::values::embed::EmbedOptions`) and `POST api/embed-options`.
//!
//! tests/fixtures/embed_options/php-payloads.json holds payloads the legacy app encrypted, with
//! what PHP's `fromEncrypted()` reads from each in Community and Plus (recorded by
//! tests/fixtures/embed_options/legacy.php): what `encrypt()` makes, values only another writer
//! would make, a payload under the previous key, and garbage. Rust must read each the same way, and
//! where PHP and the legacy checkout exist, PHP reads what Rust encrypted. The rest ports
//! tests/Unit/Values/EmbedOptionsTest.php, tests/Unit/KoelPlus/Values/EmbedOptionsTest.php and
//! tests/Feature/EmbedOptionsTest.php (`fromRequest` comes with the embed payload route, #44).

use std::sync::Arc;

use app::enums::Edition;
use app::services::license::LicenseStatus;
use app::values::embed::EmbedOptions;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

fn fixture() -> Value {
    serde_json::from_str(include_str!("../fixtures/embed_options/php-payloads.json")).expect("the fixture is JSON")
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_else(|| panic!("{value} is a string"))
}

/// An application with the fixture's `APP_KEY` and previous key.
fn keyed() -> Application {
    let fixture = fixture();
    app::testing::configure()
        .with_env("APP_KEY", text(&fixture["key"]))
        .with_env("APP_PREVIOUS_KEYS", text(&fixture["old_key"]))
        .create()
}

fn plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

fn as_array(options: &EmbedOptions) -> Value {
    json!({ "theme": options.theme, "layout": options.layout, "preview": options.preview })
}

fn edition(name: &str) -> Edition {
    if name == "plus" { Edition::Plus } else { Edition::Community }
}

/// The options a fixture `encrypt/*` case made.
fn made(case: &Value) -> EmbedOptions {
    let input = &case["input"];
    EmbedOptions::make(
        text(&input["theme"]),
        text(&input["layout"]),
        input["preview"].as_bool().unwrap(),
        edition(text(&input["edition"])),
    )
}

fn encrypt_cases(fixture: &Value) -> Vec<&Value> {
    fixture["cases"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|case| text(&case["name"]).starts_with("encrypt/"))
        .collect()
}

#[laravel::test(app = keyed)]
async fn rust_reads_what_php_encrypted(_app: Application) {
    let fixture = fixture();
    let cases = fixture["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 36);
    let mut failures = Vec::new();

    for case in cases {
        for name in ["community", "plus"] {
            let read = as_array(&EmbedOptions::from_encrypted(text(&case["payload"]), edition(name)));
            if read != case["read"][name] {
                failures.push(format!("{} in {name}: PHP reads {} but Rust {read}", case["name"], case["read"][name]));
            }
        }
    }

    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[laravel::test(app = keyed)]
async fn rust_serializes_what_php_serialized(_app: Application) {
    let fixture = fixture();
    for case in encrypt_cases(&fixture) {
        assert_eq!(made(case).serialize(), text(&case["plaintext"]), "{}", case["name"]);
    }
}

#[laravel::test(app = keyed)]
async fn php_reads_what_rust_encrypted(_app: Application) -> laravel::Result<()> {
    let Some(legacy) = app::testing::legacy_php() else {
        return Ok(());
    };
    let fixture = fixture();
    let cases = encrypt_cases(&fixture);
    let mut payloads = Vec::new();
    for case in &cases {
        payloads.push(made(case).encrypt()?);
    }
    // One under the previous key, which PHP still reads.
    let old = laravel::crypt::Encrypter::new(text(&fixture["old_key"]), laravel::crypt::Cipher::Aes256Cbc)?;
    payloads.push(EmbedOptions::make("cat", "compact", true, Edition::Plus).encrypt_with(&old)?);

    let input = json!({ "key": fixture["key"], "previous_keys": [fixture["old_key"]], "payloads": payloads });
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/embed_options/legacy.php");
    let output = std::process::Command::new("php")
        .arg(&script)
        .arg(&legacy)
        .arg("verify")
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write as _;
            child.stdin.take().unwrap().write_all(input.to_string().as_bytes())?;
            child.wait_with_output()
        })
        .expect("php runs");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let reads: Vec<Value> = serde_json::from_slice(&output.stdout).expect("PHP prints what it read");

    // PHP reads Rust's payload as it reads its own payload of the same options.
    for (index, case) in cases.iter().enumerate() {
        assert_eq!(reads[index], case["read"], "{}: {}", case["name"], payloads[index]);
    }
    assert_eq!(
        reads[cases.len()]["plus"],
        json!({ "theme": "cat", "layout": "compact", "preview": true })
    );
    Ok(())
}

// tests/Unit/Values/EmbedOptionsTest.php

#[laravel::test]
async fn make_default(_app: Application) -> laravel::Result<()> {
    let encrypted = EmbedOptions::default().encrypt()?;

    assert_eq!(
        EmbedOptions::from_encrypted(&encrypted, Edition::Community),
        EmbedOptions::make("classic", "full", false, Edition::Community)
    );
    Ok(())
}

#[laravel::test]
async fn make(_app: Application) -> laravel::Result<()> {
    let encrypted = EmbedOptions::make("classic", "compact", false, Edition::Community).encrypt()?;
    let options = EmbedOptions::from_encrypted(&encrypted, Edition::Community);

    assert_eq!((options.theme.as_str(), options.layout.as_str(), options.preview), ("classic", "compact", false));
    Ok(())
}

#[laravel::test]
async fn theme_and_preview_cannot_be_customized_for_community_license(_app: Application) -> laravel::Result<()> {
    let encrypted = EmbedOptions::make("cat", "compact", true, Edition::Community).encrypt()?;
    let options = EmbedOptions::from_encrypted(&encrypted, Edition::Community);

    assert_eq!((options.theme.as_str(), options.layout.as_str(), options.preview), ("classic", "compact", false));
    // Even a Plus payload reads as classic without preview in Community.
    let encrypted = EmbedOptions::make("cat", "compact", true, Edition::Plus).encrypt()?;
    assert_eq!(EmbedOptions::from_encrypted(&encrypted, Edition::Community), options);
    Ok(())
}

#[laravel::test]
async fn invalid_encrypted_resolves_into_default(_app: Application) {
    assert_eq!(EmbedOptions::from_encrypted("foo", Edition::Plus), EmbedOptions::default());
}

// tests/Unit/KoelPlus/Values/EmbedOptionsTest.php

#[laravel::test]
async fn theme_and_preview_can_be_customized_for_plus_license(_app: Application) -> laravel::Result<()> {
    let encrypted = EmbedOptions::make("cat", "compact", true, Edition::Plus).encrypt()?;
    let options = EmbedOptions::from_encrypted(&encrypted, Edition::Plus);

    assert_eq!((options.theme.as_str(), options.layout.as_str(), options.preview), ("cat", "compact", true));
    Ok(())
}

// tests/Feature/EmbedOptionsTest.php

async fn encrypted(response: laravel::testing::TestResponse, edition: Edition) -> EmbedOptions {
    let body: Value = response.assert_ok().json();
    EmbedOptions::from_encrypted(text(&body["encrypted"]), edition)
}

#[laravel::test]
async fn encrypt(app: Application) {
    let response = app
        .post("/api/embed-options")
        .json(json!({ "theme": "cat", "layout": "compact", "preview": true }))
        .await;

    // Community encrypts only the layout.
    assert_eq!(
        encrypted(response, Edition::Plus).await,
        EmbedOptions::make("classic", "compact", false, Edition::Plus)
    );
}

#[laravel::test]
async fn encrypt_with_plus(app: Application) {
    plus(&app);
    for (preview, expected) in [(Some(json!(true)), true), (Some(json!("1")), true), (Some(json!(0)), false), (None, false)] {
        let mut body = json!({ "theme": "cat", "layout": "compact" });
        if let Some(preview) = preview {
            body["preview"] = preview;
        }
        let response = app.post("/api/embed-options").json(body).await;

        assert_eq!(
            encrypted(response, Edition::Plus).await,
            EmbedOptions::make("cat", "compact", expected, Edition::Plus)
        );
    }
}

fn embeds_disabled() -> Application {
    app::testing::configure().with_env("EMBED_ENABLED", "false").create()
}

#[laravel::test(app = embeds_disabled)]
async fn encrypt_returns_not_found_when_embedding_disabled(app: Application) {
    app.post("/api/embed-options")
        .json(json!({ "theme": "cat", "layout": "compact", "preview": true }))
        .await
        .assert_not_found()
        // The throttle runs first, as PHP's middleware priority has it.
        .assert_header("x-ratelimit-limit", "60");
}

#[laravel::test]
async fn encrypt_validates_like_php(app: Application) {
    for (body, field) in [
        (json!({ "layout": "full" }), "theme"),
        (json!({ "theme": "x".repeat(33), "layout": "full" }), "theme"),
        (json!({ "theme": 5, "layout": "full" }), "theme"),
        (json!({ "theme": "cat" }), "layout"),
        (json!({ "theme": "cat", "layout": "tiny" }), "layout"),
        (json!({ "theme": "cat", "layout": "full", "preview": "yes" }), "preview"),
        (json!({ "theme": "cat", "layout": "full", "preview": 2 }), "preview"),
        (json!({ "theme": "cat", "layout": "full", "preview": null }), "preview"),
    ] {
        let response = app.post("/api/embed-options").json(body.clone()).await;
        response.assert_unprocessable();
        let errors: Value = response.json();
        assert_eq!(
            errors["errors"].as_object().unwrap().keys().collect::<Vec<_>>(),
            [field],
            "{body}: {errors}"
        );
    }
}

#[laravel::test]
async fn encrypt_is_limited_to_60_requests_a_minute(app: Application) {
    for _ in 0..60 {
        app.post("/api/embed-options")
            .json(json!({ "theme": "cat", "layout": "full" }))
            .await
            .assert_ok();
    }

    app.post("/api/embed-options")
        .json(json!({ "theme": "cat", "layout": "full" }))
        .await
        .assert_status(429);
}
