//! Known-answer test: Rust and PHP read each other's Crypt payloads.
//!
//! `fixtures/crypt/php-payloads.json` holds samples that the legacy app's `Crypt::encryptString`
//! and `Crypt::encrypt` encrypted under a `base64:` key and a raw key. `crypt.php` regenerates it
//! (`php crypt.php <legacy> generate`, see that file) and decrypts what Rust encrypted.

use std::path::Path;
use std::process::{Command, Stdio};

use app::crypt::SerializedString;
use app::models::User;
use hmac::{Hmac, KeyInit, Mac};
use laravel::crypt::{Cipher, Encrypter};
use laravel::testing::prelude::*;
use serde_json::{Value, json};

fn fixture() -> Value {
    serde_json::from_str(include_str!("../fixtures/crypt/php-payloads.json")).expect("the fixture is JSON")
}

/// The encrypter for a fixture key, given the way `APP_KEY` holds it.
fn encrypter(fixture: &Value, key: &str) -> Encrypter {
    Encrypter::new(fixture["keys"][key].as_str().unwrap(), Cipher::Aes256Cbc).unwrap()
}

#[test]
fn rust_decrypts_what_php_encrypted() {
    let fixture = fixture();
    let payloads = fixture["payloads"].as_array().unwrap();
    assert_eq!(payloads.len(), 20, "2 keys × 2 methods × 5 samples");

    for item in payloads {
        let encrypter = encrypter(&fixture, item["key"].as_str().unwrap());
        let payload = item["payload"].as_str().unwrap();
        let decrypted = match item["method"].as_str().unwrap() {
            "encryptString" => encrypter.decrypt_string(payload).unwrap(),
            "encrypt" => SerializedString::decrypt(payload, &encrypter).unwrap().0,
            method => panic!("unknown method {method}"),
        };

        assert_eq!(decrypted, item["plaintext"].as_str().unwrap(), "{item}");
    }
}

#[test]
fn a_php_payload_fails_under_another_key_or_method() {
    let fixture = fixture();
    let item = &fixture["payloads"][0];
    assert_eq!(
        (item["key"].as_str(), item["method"].as_str()),
        (Some("base64"), Some("encryptString"))
    );
    let payload = item["payload"].as_str().unwrap();

    assert!(encrypter(&fixture, "raw").decrypt_string(payload).is_err());
    // encryptString's plaintext isn't serialized, so reading it as encrypt's fails.
    assert!(SerializedString::decrypt(payload, &encrypter(&fixture, "base64")).is_err());
}

#[test]
fn php_decrypts_what_rust_encrypted() {
    let fixture = fixture();
    let mut items = Vec::new();
    let mut plaintexts = Vec::new();
    for item in fixture["payloads"].as_array().unwrap() {
        let (key, method, plaintext) = (
            item["key"].as_str().unwrap(),
            item["method"].as_str().unwrap(),
            item["plaintext"].as_str().unwrap(),
        );
        let encrypter = encrypter(&fixture, key);
        let payload = match method {
            "encryptString" => encrypter.encrypt_string(plaintext).unwrap(),
            _ => SerializedString::from(plaintext).encrypt(&encrypter).unwrap(),
        };
        items.push(json!({ "key": key, "method": method, "payload": payload }));
        plaintexts.push(json!(plaintext));
    }

    let Some(legacy) = app::testing::legacy_php() else {
        return;
    };

    assert_eq!(php_decrypt(&legacy, &Value::Array(items)), Value::Array(plaintexts));
}

/// Each Subsonic API key the legacy app gave a fixture user reads as its plaintext: it matches the
/// HMAC PHP stored next to it (`ApiKeyAuthenticator::hash`, keyed with the `APP_KEY` string).
#[laravel::test(app = app::testing::php_final_fixture)]
async fn a_subsonic_api_key_php_set_reads_as_its_plaintext(_app: Application) -> laravel::Result<()> {
    let users = User::query().order_by(User::id).get().await?;
    assert_eq!(users.len(), 2);

    for user in users {
        let key = user.subsonic_api_key.as_deref().expect("PHP gave every user a key");
        let mut mac = Hmac::<sha2::Sha256>::new_from_slice(app::testing::php_fixture_app_key().as_bytes()).unwrap();
        mac.update(key.as_bytes());
        let hash: String = mac
            .finalize()
            .into_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(Some(hash), user.subsonic_api_key_hash, "user {}", user.id);
    }

    Ok(())
}

fn php_decrypt(legacy: &Path, items: &Value) -> Value {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/crypt/crypt.php");
    let mut php = Command::new("php")
        .arg(script)
        .arg(legacy)
        .arg("decrypt")
        .current_dir(legacy)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(&mut php.stdin.take().unwrap(), items.to_string().as_bytes()).unwrap();
    let output = php.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));

    serde_json::from_slice(&output.stdout).unwrap()
}
