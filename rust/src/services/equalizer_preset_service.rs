//! Port of app/Services/EqualizerPresetService.php: a user's own equalizer presets, kept in
//! `users.preferences` under `equalizer_presets`, sorted by name.

use std::cmp::Ordering;

use serde_json::Value;

use crate::models::User;
use crate::models::user_preferences::EqualizerPreset;
use crate::services::user_service;

/// `addPresetForUser`: saves the preset under a new ULID among the user's presets, sorted by name
/// as PHP's `strcasecmp` does (ASCII letters case-insensitive, other bytes as they are), and
/// returns it as saved.
///
/// # Errors
///
/// Fails when the user's preferences can't be read or the database fails.
pub async fn add_preset_for_user(user: &mut User, preset: EqualizerPreset) -> laravel::Result<EqualizerPreset> {
    let saved = EqualizerPreset {
        id: Some(laravel::str::ulid().to_string()),
        ..preset
    };
    let added = saved.clone();

    user_service::update_preferences(user, move |preferences| {
        let mut presets = preferences.equalizer_presets.clone();
        presets.push(added.clone());
        // PHP's `usort` is stable, as `sort_by` is.
        presets.sort_by(|a, b| strcasecmp(a.name.as_deref(), b.name.as_deref()));

        preferences.set("equalizer_presets", serde_json::to_value(presets)?)
    })
    .await?;

    Ok(saved)
}

/// `removePresetForUser`: removes the user's preset with this ID, if there is one.
///
/// # Errors
///
/// Fails when the user's preferences can't be read or the database fails.
pub async fn remove_preset_for_user(user: &mut User, id: &str) -> laravel::Result<()> {
    let id = id.to_owned();

    user_service::update_preferences(user, move |preferences| {
        let remaining: Vec<Value> = preferences
            .equalizer_presets
            .iter()
            .filter(|preset| preset.id.as_deref() != Some(id.as_str()))
            .map(serde_json::to_value)
            .collect::<Result<_, _>>()?;

        preferences.set("equalizer_presets", Value::Array(remaining))
    })
    .await
}

/// PHP's `strcasecmp` of two `(string)` names.
fn strcasecmp(a: Option<&str>, b: Option<&str>) -> Ordering {
    let a = a.unwrap_or_default().bytes().map(|byte| byte.to_ascii_lowercase());
    let b = b.unwrap_or_default().bytes().map(|byte| byte.to_ascii_lowercase());

    a.cmp(b)
}
