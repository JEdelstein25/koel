//! Equalizer presets: tests/Feature/EqualizerPresetTest.php and
//! tests/Integration/Services/EqualizerPresetServiceTest.php, plus what PHP reads back from the
//! preferences Rust writes.

use app::models::User;
use app::models::user_preferences::EqualizerPreset;
use app::services::{equalizer_preset_service, token_manager};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const VALID_GAINS: [i64; 10] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];

async fn token(user: &User) -> laravel::Result<String> {
    Ok(token_manager::create_token(user, &["*"]).await?.plain_text_token)
}

async fn store(app: &Application, user: &User, body: Value) -> laravel::Result<TestResponse> {
    Ok(app.post("/api/me/equalizer-presets").token(token(user).await?).json(body).await)
}

async fn presets(user: &User) -> laravel::Result<Vec<EqualizerPreset>> {
    Ok(User::find_or_fail(user.id).await?.decoded_preferences()?.equalizer_presets)
}

fn names(presets: &[EqualizerPreset]) -> Vec<&str> {
    presets.iter().filter_map(|preset| preset.name.as_deref()).collect()
}

fn preset(name: &str) -> EqualizerPreset {
    EqualizerPreset {
        id: None,
        name: Some(name.into()),
        preamp: 0.0,
        gains: vec![0.0; 10],
    }
}

#[laravel::test]
async fn store_requires_authentication(app: Application) -> laravel::Result<()> {
    app.post("/api/me/equalizer-presets")
        .json(json!({ "name": "My Bass", "preamp": 0, "gains": VALID_GAINS }))
        .await
        .assert_unauthorized();
    Ok(())
}

#[laravel::test]
async fn store_returns_preset_with_server_minted_ulid(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let response = store(&app, &user, json!({ "name": "My Bass", "preamp": 1.5, "gains": VALID_GAINS })).await?;

    response.assert_ok();
    let body = response.json();
    let id = body["id"].as_str().expect("an id");
    assert_eq!(id.len(), 26);
    assert!(id.bytes().all(|byte| byte.is_ascii_digit() || byte.is_ascii_uppercase()));
    assert_eq!(body["name"], "My Bass");
    assert_eq!(body["preamp"], 1.5);
    assert_eq!(body["gains"], json!(VALID_GAINS));

    let stored = presets(&user).await?;
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].id.as_deref(), Some(id));
    assert_eq!(stored[0].name.as_deref(), Some("My Bass"));
    Ok(())
}

#[laravel::test]
async fn store_keeps_presets_sorted_alphabetically_by_name(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    // strcasecmp: ASCII letters regardless of case, `_` before letters, non-ASCII bytes after them.
    for name in ["Zeta", "Ébène", "alpha", "_under", "Mu"] {
        store(&app, &user, json!({ "name": name, "preamp": 0, "gains": VALID_GAINS }))
            .await?
            .assert_ok();
    }

    assert_eq!(names(&presets(&user).await?), ["_under", "alpha", "Mu", "Zeta", "Ébène"]);
    Ok(())
}

#[laravel::test]
async fn store_rejects_blank_name(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    store(&app, &user, json!({ "name": "", "preamp": 0, "gains": VALID_GAINS }))
        .await?
        .assert_unprocessable();
    Ok(())
}

#[laravel::test]
async fn store_rejects_gains_of_wrong_length(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    store(&app, &user, json!({ "name": "X", "preamp": 0, "gains": [1, 2, 3] }))
        .await?
        .assert_unprocessable();
    Ok(())
}

#[laravel::test]
async fn store_rejects_out_of_range_preamp_or_gain(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    store(&app, &user, json!({ "name": "X", "preamp": 50, "gains": VALID_GAINS }))
        .await?
        .assert_unprocessable();
    store(&app, &user, json!({ "name": "X", "preamp": 0, "gains": [50, 0, 0, 0, 0, 0, 0, 0, 0, 0] }))
        .await?
        .assert_unprocessable();
    assert!(presets(&user).await?.is_empty());
    Ok(())
}

/// Laravel reports every failing rule unless `required` failed, sizes text by its length and
/// arrays by their count, and checks floats at PHP's 14 digits; the corpus compares the rest.
#[laravel::test]
async fn store_reports_every_failing_rule_as_php_does(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let response = store(
        &app,
        &user,
        json!({
            "name": 5,
            "preamp": "abcdefghijklmnopqrstuvwxyz",
            "gains": [20.00000000000001, "20.0000000000000000001", "x", [1], "  ", 0, 0, 0, 0],
        }),
    )
    .await?;

    response.assert_unprocessable();
    assert_eq!(
        response.json()["errors"],
        json!({
            "name": ["The name must be a string."],
            "preamp": ["The preamp must be a number.", "The preamp must be between -20 and 20."],
            "gains": ["The gains must contain 10 items."],
            "gains.1": ["The gains.1 must be between -20 and 20."],
            "gains.2": ["The gains.2 must be a number."],
            "gains.3": ["The gains.3 must be a number."],
            "gains.4": ["The gains.4 field is required."],
        })
    );
    Ok(())
}

#[laravel::test]
async fn destroy_removes_the_matching_preset(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let keep = store(&app, &user, json!({ "name": "Keep", "preamp": 0, "gains": VALID_GAINS })).await?.json()["id"].clone();
    let drop = store(&app, &user, json!({ "name": "Drop", "preamp": 0, "gains": VALID_GAINS })).await?.json()["id"].clone();

    app.delete(format!("/api/me/equalizer-presets/{}", drop.as_str().unwrap()))
        .token(token(&user).await?)
        .await
        .assert_no_content();

    let remaining: Vec<_> = presets(&user).await?.into_iter().map(|preset| preset.id).collect();
    assert_eq!(remaining, [keep.as_str().map(str::to_owned)]);
    Ok(())
}

#[laravel::test]
async fn destroy_is_a_no_op_for_unknown_ids(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    store(&app, &user, json!({ "name": "Keep", "preamp": 0, "gains": VALID_GAINS }))
        .await?
        .assert_ok();

    app.delete("/api/me/equalizer-presets/01HUNKNOWN0000000000000000")
        .token(token(&user).await?)
        .await
        .assert_no_content();

    assert_eq!(presets(&user).await?.len(), 1);
    Ok(())
}

#[laravel::test]
async fn destroy_requires_authentication(app: Application) -> laravel::Result<()> {
    app.delete("/api/me/equalizer-presets/01HSOMEPRESETID000000000")
        .header("accept", "application/json")
        .await
        .assert_unauthorized();
    Ok(())
}

#[laravel::test]
async fn adding_a_preset_keeps_presets_saved_after_the_user_was_loaded(_app: Application) -> laravel::Result<()> {
    let mut user = User::factory().create().await?;
    let mut same_user_loaded_earlier = User::find_or_fail(user.id).await?;

    equalizer_preset_service::add_preset_for_user(&mut user, preset("Bass")).await?;
    equalizer_preset_service::add_preset_for_user(&mut same_user_loaded_earlier, preset("Treble")).await?;

    assert_eq!(names(&presets(&user).await?), ["Bass", "Treble"]);
    Ok(())
}

#[laravel::test]
async fn removing_a_preset_keeps_presets_saved_after_the_user_was_loaded(_app: Application) -> laravel::Result<()> {
    let mut user = User::factory().create().await?;
    let bass = equalizer_preset_service::add_preset_for_user(&mut user, preset("Bass")).await?;
    let mut same_user_loaded_earlier = User::find_or_fail(user.id).await?;

    equalizer_preset_service::add_preset_for_user(&mut user, preset("Treble")).await?;
    equalizer_preset_service::remove_preset_for_user(&mut same_user_loaded_earlier, bass.id.as_deref().unwrap()).await?;

    assert_eq!(names(&presets(&user).await?), ["Treble"]);
    Ok(())
}

/// The column keeps PHP's `json_encode` of the floats: whole ones as integers, tiny ones as
/// `1.0e-5`, and `-0` for a negative zero.
#[laravel::test]
async fn stored_floats_are_written_as_php_writes_them(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let response = store(
        &app,
        &user,
        json!({ "name": "Floats", "preamp": 0.00001, "gains": [1.0, -2.5, 0.0001, -0.0, "-0", 0, 0, 0, 0, 0] }),
    )
    .await?;

    response.assert_ok();
    let column = User::find_or_fail(user.id).await?.preferences.unwrap();
    assert!(
        column.contains(r#""name":"Floats","preamp":1.0e-5,"gains":[1,-2.5,0.0001,-0,0,0,0,0,0,0]}"#),
        "{column}"
    );
    Ok(())
}
