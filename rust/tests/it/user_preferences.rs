//! Preferences extensions register (`app::models::user_preferences::register`): the register cases
//! of tests/Unit/Values/User/UserPreferencesTest.php and UpdateUserPreferenceTest's
//! saveARegisteredPreference. PHP's refuseToRegisterAnAbstractPreferenceClass has no Rust
//! counterpart: only a concrete type can implement `Preference`.

use app::models::user_preferences::{self, Preference, php_bool, php_float};
use app::models::{Organization, User, UserPreferences};
use app::services::token_manager;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

/// tests/Fakes/FakeExtensionPreference.php: a boolean preference that defaults to true.
#[derive(Default)]
struct FakeExtensionPreference;

impl Preference for FakeExtensionPreference {
    fn key(&self) -> &str {
        "fake_extension"
    }

    fn default_value(&self) -> Value {
        json!(true)
    }

    fn cast(&self, value: Value) -> laravel::Result<Value> {
        Ok(json!(php_bool(&value)))
    }
}

/// A float preference cast as `VolumePreference` is, which refuses negative values the way a
/// preference's `assert()` does.
#[derive(Default)]
struct FakeLoudnessPreference;

impl Preference for FakeLoudnessPreference {
    fn key(&self) -> &str {
        "fake_loudness"
    }

    fn default_value(&self) -> Value {
        json!(7.0)
    }

    fn cast(&self, value: Value) -> laravel::Result<Value> {
        let loudness = php_float(&value);
        if loudness < 0.0 {
            return Err(laravel::Error::msg("fake_loudness can't be negative"));
        }

        Ok(json!(loudness))
    }
}

/// An encrypted preference the preferences endpoint may not set.
#[derive(Default)]
struct FakeSecretPreference;

impl Preference for FakeSecretPreference {
    fn key(&self) -> &str {
        "fake_secret"
    }

    fn is_customizable(&self) -> bool {
        false
    }

    fn is_encrypted(&self) -> bool {
        true
    }
}

/// Takes the built-in `volume` key.
#[derive(Default)]
struct VolumePreference;

impl Preference for VolumePreference {
    fn key(&self) -> &str {
        "volume"
    }
}

/// Another type with `fake_extension`'s key.
#[derive(Default)]
struct OtherFakeExtensionPreference;

impl Preference for OtherFakeExtensionPreference {
    fn key(&self) -> &str {
        "fake_extension"
    }
}

fn read(column: Value) -> laravel::Result<UserPreferences> {
    UserPreferences::from_column(Some(&column.to_string()))
}

#[laravel::test]
async fn registered_preference_reads_its_default_even_after_preferences_were_used(
    _app: Application,
) -> laravel::Result<()> {
    assert!(!UserPreferences::default().registered.contains_key("fake_extension"));

    user_preferences::register::<FakeExtensionPreference>()?;

    assert_eq!(UserPreferences::from_column(None)?.registered["fake_extension"], json!(true));
    assert_eq!(UserPreferences::default().registered["fake_extension"], json!(true));
    Ok(())
}

#[laravel::test]
async fn registered_preferences_cast_like_built_ins(_app: Application) -> laravel::Result<()> {
    user_preferences::register::<FakeExtensionPreference>()?;
    user_preferences::register::<FakeLoudnessPreference>()?;

    // filter_var(.., FILTER_VALIDATE_BOOLEAN) and (float), as the built-in boolean preferences
    // and `volume` read them; null reads as the default.
    let preferences = read(json!({ "fake_extension": "off", "fake_loudness": "3.5abc", "volume": "3.5abc" }))?;
    assert_eq!(preferences.registered["fake_extension"], json!(false));
    assert_eq!(preferences.registered["fake_loudness"], json!(3.5));
    assert_eq!(preferences.volume, 3.5);
    let preferences = read(json!({ "fake_extension": "yes", "fake_loudness": null }))?;
    assert_eq!(preferences.registered["fake_extension"], json!(true));
    assert_eq!(preferences.registered["fake_loudness"], json!(7.0));

    let preferences = UserPreferences::default()
        .set("fake_extension", json!(0))?
        .set("fake_loudness", json!(2))?;
    assert_eq!(preferences.registered["fake_extension"], json!(false));
    assert_eq!(preferences.registered["fake_loudness"], json!(2.0));
    // A value the preference refuses fails, as PHP's assert() throws.
    assert!(preferences.set("fake_loudness", json!(-1)).is_err());
    assert!(read(json!({ "fake_loudness": -1 })).is_err());
    Ok(())
}

#[laravel::test]
async fn refuse_to_register_a_preference_whose_key_is_taken(_app: Application) -> laravel::Result<()> {
    assert!(user_preferences::register::<VolumePreference>().is_err());

    user_preferences::register::<FakeExtensionPreference>()?;
    // The same preference again does nothing; another one with its key is refused.
    user_preferences::register::<FakeExtensionPreference>()?;
    assert!(user_preferences::register::<OtherFakeExtensionPreference>().is_err());

    let keys: Vec<String> = UserPreferences::default().registered.keys().cloned().collect();
    assert_eq!(keys, ["fake_extension"]);
    Ok(())
}

#[laravel::test]
async fn registered_preferences_are_written_after_the_built_ins(_app: Application) -> laravel::Result<()> {
    user_preferences::register::<FakeSecretPreference>()?;
    user_preferences::register::<FakeExtensionPreference>()?;

    let preferences = read(json!({ "nobody_registered": 1, "fake_extension": false }))?.set("fake_secret", json!("s3cret"))?;
    let column: serde_json::Map<String, Value> = serde_json::from_str(&preferences.to_column()?)?;

    // In registration order after PHP's last built-in, without the key nobody registered.
    let keys: Vec<&str> = column.keys().map(String::as_str).collect();
    assert_eq!(keys[keys.len() - 3..], ["volume", "fake_secret", "fake_extension"]);
    assert!(!column.contains_key("nobody_registered"));
    assert_eq!(column["fake_extension"], json!(false));
    // Encrypted in the column, decrypted when read back.
    let ciphertext = column["fake_secret"].as_str().unwrap();
    assert_eq!(laravel::crypt::decrypt_string(ciphertext)?, "s3cret");
    assert_eq!(UserPreferences::encrypted_keys(), ["lastfm_session_key", "listenbrainz_token", "fake_secret"]);
    let column = serde_json::to_string(&column)?;
    assert_eq!(UserPreferences::from_column(Some(&column))?.registered["fake_secret"], json!("s3cret"));
    Ok(())
}

async fn create_user() -> laravel::Result<User> {
    create!(User {
        organization_id: Organization::default_organization().await?.id,
        name: "Extended",
        email: "extended@koel.test",
        password: "secret-password",
    })
    .await
}

#[laravel::test]
async fn save_a_registered_preference(app: Application) -> laravel::Result<()> {
    user_preferences::register::<FakeExtensionPreference>()?;
    user_preferences::register::<FakeSecretPreference>()?;
    let user = create_user().await?;
    let token = token_manager::create_token(&user, &["*"]).await?.plain_text_token;

    app.patch("/api/me/preferences")
        .token(&token)
        .json(json!({ "key": "fake_extension", "value": false }))
        .await
        .assert_no_content();
    // A registered preference that isn't customizable is refused like the built-in ones.
    app.patch("/api/me/preferences")
        .token(&token)
        .json(json!({ "key": "fake_secret", "value": "s3cret" }))
        .await
        .assert_unprocessable();

    let user = User::find_or_fail(user.id).await?;
    let preferences = user.decoded_preferences()?;
    assert_eq!(preferences.registered["fake_extension"], json!(false));
    assert_eq!(preferences.registered["fake_secret"], Value::Null);
    // The user's JSON shows it with the built-ins.
    let me = app.get("/api/me").token(&token).await.json();
    assert_eq!(me["preferences"]["fake_extension"], json!(false));
    assert_eq!(me["preferences"]["volume"], json!(7));
    Ok(())
}
