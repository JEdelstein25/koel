//! `SettingRepository`.

use indexmap::IndexMap;
use laravel::db::col;
use serde_json::Value;

use crate::models::Setting;

/// The install-wide settings (those of no organization), decoded and keyed by name.
pub async fn get_install_wide_as_key_value_array() -> laravel::Result<IndexMap<String, Value>> {
    Setting::query()
        .filter(col("organization_id").is_null())
        .get()
        .await?
        .into_iter()
        .map(|setting| Ok((setting.key.clone(), setting.decoded()?.unwrap_or(Value::Null))))
        .collect()
}
